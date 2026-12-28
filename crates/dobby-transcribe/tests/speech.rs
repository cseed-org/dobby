//! The real program with the real model, from `scripts/speech.sh`. In a CI job of its own.
#![cfg(all(target_os = "linux", feature = "speech"))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stdout)]

use dobby_app::meetings::transcriber::{Limits, ProcessTranscriber};
use dobby_core::{
    ErrorKind,
    ports::transcriber::{Transcriber, TranscriptionSession},
    transcription::{MODEL_FILES, Passage, Segment},
};
use dobby_testkit::contract;
use std::{os::unix::fs::PermissionsExt, path::PathBuf};

const SECOND: usize = 16_000;
/// Part of the sentence that comes with the model.
const ASK: &str = "it is certainly very like the old portrait";

fn program() -> PathBuf {
    env!("CARGO_BIN_EXE_dobby-transcribe").into()
}

fn model() -> PathBuf {
    std::env::var_os("DOBBY_SPEECH_MODEL").expect("run scripts/speech.sh first").into()
}

fn real() -> ProcessTranscriber {
    ProcessTranscriber::new(program(), model(), Limits::default())
}

/// About 7 seconds of somebody speaking, which come with the model.
fn sentence() -> Vec<i16> {
    let file = std::fs::read(model().join("sentence.wav")).unwrap();
    assert_eq!(&file[36..40], b"data");
    assert_eq!(u32::from_le_bytes(file[24..28].try_into().unwrap()), SECOND as u32);
    file[44..].as_chunks().0.iter().map(|sample| i16::from_le_bytes(*sample)).collect()
}

/// Hiss, as from a cheap microphone in a loud room. Always the same.
fn hiss(seconds: usize, loudness: i32) -> Vec<i16> {
    let mut state = 1_u32;
    let next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        ((state >> 16) as i32 % (2 * loudness + 1) - loudness) as i16
    };
    std::iter::repeat_with(next).take(seconds * SECOND).collect()
}

async fn start() -> Box<dyn TranscriptionSession> {
    let begin = std::time::Instant::now();
    let session = real().start().await.unwrap_or_else(|error| panic!("{}", error.user_text()));
    println!("ready after {} ms", begin.elapsed().as_millis());
    session
}

async fn write_down(audio: &[i16]) -> Vec<Segment> {
    let mut session = start().await;
    // As a recorder sends it, and not on the borders of anything.
    for some in audio.chunks(5 * SECOND + 77) {
        session.push(some).await.unwrap();
    }
    session.finish().await.unwrap().into_iter().map(speech).collect()
}

fn speech(passage: Passage) -> Segment {
    match passage {
        Passage::Speech(segment) => segment,
        Passage::Gap { .. } => panic!("it broke off"),
    }
}

fn show(segments: &[Segment]) {
    for segment in segments {
        println!("{}-{}: {}", segment.start_ms, segment.end_ms, segment.text.expose());
    }
}

fn words(segments: &[Segment]) -> String {
    let all: Vec<_> = segments.iter().map(|segment| segment.text.expose().to_lowercase()).collect();
    all.join(" ").replace(|mark: char| !mark.is_alphanumeric() && mark != ' ', "")
}

#[tokio::test]
async fn it_keeps_the_contract() {
    contract::transcriber(&real()).await;
}

#[tokio::test]
async fn it_writes_down_what_was_said_and_when() {
    let silence = vec![0; 3 * SECOND];
    let sentence = sentence();
    let length = (sentence.len() / 16) as u64;
    let found =
        write_down(&[&silence[..], &sentence, &silence, &sentence, &silence].concat()).await;
    show(&found);
    let said = words(&found);
    assert_eq!(said.matches(ASK).count(), 2, "{said}");
    assert!(found[0].start_ms.abs_diff(3000) < 1000);
    assert!(found.last().unwrap().end_ms.abs_diff(6000 + 2 * length) < 1000);
    assert!(found.is_sorted_by(|a, b| a.end_ms <= b.start_ms));
}

/// The sentence without the moments between its words, so that nobody hears a pause in it.
fn breathless() -> Vec<i16> {
    let is_loud = |part: &&[i16]| part.iter().any(|sample| sample.unsigned_abs() > 1000);
    sentence().chunks(SECOND / 50).filter(is_loud).flatten().copied().collect()
}

fn longest(segments: &[Segment]) -> u64 {
    segments.iter().map(|segment| segment.end_ms - segment.start_ms).max().unwrap()
}

#[tokio::test]
async fn it_goes_on_while_people_talk_without_a_pause() {
    let once = breathless();
    let times = 90 * SECOND / once.len();
    let found = write_down(&once.repeat(times)).await;
    show(&found);
    // The first shows that the detector heard no pause.
    assert!((20_000..=30_000).contains(&longest(&found)));
    let heard = words(&found).matches("portrait").count();
    // A cut can cost a word.
    assert!(heard + 4 >= times, "{heard} of {times}");
}

/// Many people at once who never pause, all of them the voice of the sentence, faster and slower.
fn crowd(samples: usize, loudness: f32) -> Vec<f32> {
    let voice = breathless();
    let mut crowd = vec![0.0; samples];
    for person in 0..6_u16 {
        let speed = 0.85 + 0.06 * f32::from(person);
        let from = usize::from(person) * 7919;
        for (at, sample) in crowd.iter_mut().enumerate() {
            let place = (at as f32 * speed) as usize + from;
            *sample += f32::from(voice[place % voice.len()]) * loudness;
        }
    }
    crowd
}

/// In a crowd the detector hardly ever hears a pause. The text has to come all the same.
#[tokio::test]
async fn text_keeps_coming_in_a_crowd_that_never_pauses() {
    let sentence = sentence();
    let mut room = crowd(90 * SECOND, 0.4);
    // Somebody near the microphone, every 15 seconds.
    for start in (5 * SECOND..room.len() - sentence.len()).step_by(15 * SECOND) {
        for (sample, said) in room[start..].iter_mut().zip(&sentence) {
            *sample += f32::from(*said);
        }
    }
    let room: Vec<_> = room.iter().map(|sample| *sample as i16).collect();

    let mut session = start().await;
    for some in room.chunks(5 * SECOND) {
        session.push(some).await.unwrap();
    }
    // The recording goes on. Only what the current piece holds may wait: 30 seconds and a moment.
    let mut found = vec![];
    let soon = tokio::time::Instant::now() + std::time::Duration::from_secs(90);
    loop {
        let news = session.heard().await.unwrap();
        found.extend(news.passages);
        if news.heard_ms - news.done_ms <= 31_000 {
            break;
        }
        assert!(tokio::time::Instant::now() < soon, "stuck at {} ms", news.done_ms);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    found.extend(session.finish().await.unwrap());
    let found: Vec<_> = found.into_iter().map(speech).collect();
    show(&found);
    assert!((20_000..=30_000).contains(&longest(&found)));
    assert!(found.is_sorted_by(|a, b| a.end_ms <= b.start_ms));
}

#[tokio::test]
async fn it_understands_a_quiet_voice() {
    for quieter in [10, 40] {
        let sentence: Vec<_> = sentence().iter().map(|sample| sample / quieter).collect();
        let silence = vec![0; 2 * SECOND];
        let said = words(&write_down(&[&silence[..], &sentence, &silence].concat()).await);
        println!("{quieter} times quieter: {said}");
        assert_eq!(said.matches(ASK).count(), 1, "{quieter} times quieter: {said}");
    }
}

#[tokio::test]
async fn silence_and_noise_give_no_text() {
    let noise = [vec![0; 20 * SECOND], hiss(20, 300), hiss(20, 6000)].concat();
    assert_eq!(write_down(&noise).await, []);
    // Broken audio: nothing but the ends of the scale.
    let end = |at: usize| if at % 7 < 3 { i16::MIN } else { i16::MAX };
    let broken: Vec<_> = (0..20 * SECOND).map(end).collect();
    assert_eq!(words(&write_down(&broken).await), "");
}

/// The whole memory of the process is locked and none of it was ever written to a disk.
#[tokio::test]
async fn its_memory_stays_off_the_disk() {
    let mut session = start().await;
    session.push(&sentence()).await.unwrap();
    let id = std::fs::read_to_string("/proc/thread-self/children").unwrap();
    let status = std::fs::read_to_string(format!("/proc/{}/status", id.trim())).unwrap();
    let kilobytes = |name: &str| -> u64 {
        let line = status.lines().find(|line| line.starts_with(name)).unwrap();
        line.split_whitespace().nth(1).unwrap().parse().unwrap()
    };
    println!("{} MB in memory", kilobytes("VmRSS") / 1024);
    assert!(kilobytes("VmLck") >= kilobytes("VmRSS"));
    assert_eq!(kilobytes("VmSwap"), 0);
    // The real model works behind the wall: see `wall.rs`.
    assert_eq!(kilobytes("Seccomp:"), 2);
    assert!(!session.finish().await.unwrap().is_empty());
}

/// What it asks the system for once it is closed off, watched with `strace`. The library could go on without
/// something that it is refused, and only be slower or wrong now and then.
#[tokio::test]
async fn it_needs_nothing_that_it_is_refused() {
    let name = |end: &str| std::env::temp_dir().join(format!("dobby-{}-{end}", std::process::id()));
    let (starter, trace) = (name("strace"), name("trace"));
    let line = format!("exec strace -f -qq -o {} {}", trace.display(), program().display());
    std::fs::write(&starter, format!("#!/bin/sh\n{line}\n")).unwrap();
    std::fs::set_permissions(&starter, std::fs::Permissions::from_mode(0o700)).unwrap();
    let transcriber = ProcessTranscriber::new(starter.clone(), model(), Limits::default());
    let mut session = transcriber.start().await.unwrap();
    let silence = vec![0; 2 * SECOND];
    session.push(&[&sentence()[..], &silence, &sentence(), &silence].concat()).await.unwrap();
    let said: Vec<_> = session.finish().await.unwrap().into_iter().map(speech).collect();
    let lines = std::fs::read_to_string(&trace).unwrap();
    std::fs::remove_file(starter).unwrap();
    std::fs::remove_file(trace).unwrap();
    assert_eq!(words(&said).matches(ASK).count(), 2);

    // The process, then the call, which can end on a later line than it began.
    let call = |line: &str| {
        let line = line.split_once(' ').unwrap_or_default().1.trim_start();
        let line = line.strip_prefix("<... ").unwrap_or(line);
        line.split(['(', ' ']).next().unwrap_or_default().to_owned()
    };
    let count = |lines: &[&str]| {
        let mut counts = std::collections::BTreeMap::<String, usize>::new();
        for line in lines.iter().copied() {
            *counts.entry(call(line)).or_default() += 1;
        }
        counts
    };
    let lines: Vec<_> = lines.lines().collect();
    let steps: Vec<_> = (0..lines.len()).filter(|at| call(lines[*at]) == "seccomp").collect();
    let (first, last) = (steps[0], steps[steps.len() - 1]);
    assert!(first < last);
    let refused = |lines: &[&str]| {
        count(&lines.iter().copied().filter(|line| line.contains(" EPERM ")).collect::<Vec<_>>())
    };
    println!("refused while it loads: {:?}", refused(&lines[first..last]));
    println!("asked for after that: {:?}", count(&lines[last..]));
    let mut refused = refused(&lines[last..]);
    for line in lines[last..].iter().filter(|line| line.contains(" EPERM ")) {
        println!("refused after that: {line}");
    }
    // The C library asks once for a setting of the system's memory, and does without.
    if refused.get("openat") == Some(&1) {
        refused.remove("openat");
    }
    assert!(refused.is_empty(), "{refused:?}");
}

/// The library would end the process without saying why.
#[tokio::test]
async fn a_model_that_it_may_not_read_is_named() {
    let folder = std::env::temp_dir().join(format!("dobby-unreadable-{}", std::process::id()));
    std::fs::create_dir(&folder).unwrap();
    for file in MODEL_FILES {
        std::fs::write(folder.join(file), "").unwrap();
    }
    let nobody = std::fs::Permissions::from_mode(0o0);
    std::fs::set_permissions(folder.join(MODEL_FILES[4]), nobody).unwrap();
    let transcriber = ProcessTranscriber::new(program(), folder.clone(), Limits::default());
    let Err(refused) = transcriber.start().await else { panic!("it started") };
    std::fs::remove_dir_all(folder).unwrap();
    assert_eq!(refused.kind(), ErrorKind::NotConfigured);
    assert!(refused.user_text().contains("speech model"), "{}", refused.user_text());
}

#[tokio::test]
async fn without_locked_memory_it_takes_no_audio() {
    let folder = std::env::temp_dir().join(format!("dobby-unlocked-{}", std::process::id()));
    std::fs::write(&folder, format!("#!/bin/sh\nulimit -l 64\nexec {}\n", program().display()))
        .unwrap();
    std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
    let transcriber = ProcessTranscriber::new(folder.clone(), model(), Limits::default());
    let Err(refused) = transcriber.start().await else { panic!("it started") };
    std::fs::remove_file(folder).unwrap();
    assert_eq!(refused.kind(), ErrorKind::NotConfigured);
    assert!(refused.user_text().contains("off the disk"), "{}", refused.user_text());
}
