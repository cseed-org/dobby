use crate::{
    engine::{Engine, WINDOW},
    input::{Next, Queue},
    memory,
    pieces::{Piece, Pieces},
    protect::{self, Memory, Pipes},
    wall,
};
use dobby_core::transcription::{
    Event, FailureReason, PROTOCOL_VERSION, SAMPLE_RATE, Segment, Start,
};
use std::{
    fs::File,
    io::{Read, Write},
    process::ExitCode,
};
use zeroize::{Zeroize, Zeroizing};

const MAX_START_LINE: usize = 4096;

type Outcome<T> = Result<T, FailureReason>;

/// The whole program. `load` gets the model's folder.
pub fn run<E: Engine>(memory: Memory, load: impl FnOnce(&str) -> Outcome<E>) -> ExitCode {
    // A panic's own text can quote what was said. And one thread that panics must not leave the others waiting.
    std::panic::set_hook(Box::new(|_| protect::leave()));
    let Ok(Pipes { mut input, mut output }) = protect::pipes() else { return ExitCode::FAILURE };
    let sealed = protect::seal(memory).map_err(|_| FailureReason::MemoryNotLocked);
    let ended = sealed.and_then(|()| {
        let mut last_words = output.try_clone().map_err(|_| FailureReason::Internal)?;
        let watch = memory::Watch::open().map_err(|_| FailureReason::Internal)?;
        let start = read_start(&mut input)?;
        let has_landlock = wall::close_off(&start.model).ok_or(FailureReason::NotClosedOff)?;
        // From here on, because the model takes the most.
        std::thread::spawn(move || {
            watch.wait_until_full();
            let _ = send(&mut last_words, &Event::Failed { reason: FailureReason::MemoryFull });
            protect::leave();
        });
        let engine = load(&start.model)?;
        record(input, &mut output, engine, &Event::Ready { has_landlock })
    });
    let last = match ended {
        Ok(()) => Event::Done,
        Err(reason) => Event::Failed { reason },
    };
    // If Dobby is gone, there is nobody left to tell.
    let is_told = send(&mut output, &last).is_ok();
    if ended.is_ok() && is_told { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

/// Byte by byte, because the audio follows in the same pipe.
fn read_start(input: &mut impl Read) -> Outcome<Start> {
    let mut line = vec![];
    for _ in 0..MAX_START_LINE {
        let mut byte = [0];
        input.read_exact(&mut byte).map_err(|_| FailureReason::BadInput)?;
        if byte == *b"\n" {
            break;
        }
        line.extend(byte);
    }
    let start: Start = serde_json::from_slice(&line).map_err(|_| FailureReason::BadInput)?;
    if start.version == PROTOCOL_VERSION { Ok(start) } else { Err(FailureReason::BadInput) }
}

fn send(output: &mut impl Write, event: &Event) -> Outcome<()> {
    let mut line = serde_json::to_vec(event).map_err(|_| FailureReason::Internal)?;
    line.push(b'\n');
    output.write_all(&line).map_err(|_| FailureReason::Internal)
}

fn record(input: File, output: &mut impl Write, engine: impl Engine, ready: &Event) -> Outcome<()> {
    let queue = Queue::default();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            if queue.fill(input).is_err() {
                protect::leave();
            }
        });
        let ended = listen(&queue, output, engine, ready);
        if ended.is_err() {
            // The other thread may wait for audio that never comes. The reason first.
            if let Err(reason) = ended {
                let _ = send(output, &Event::Failed { reason });
            }
            protect::leave();
        }
        ended
    })
}

/// Dobby sends audio only after `ready`. Until then every thread has to be there.
fn listen(
    queue: &Queue,
    output: &mut impl Write,
    engine: impl Engine,
    ready: &Event,
) -> Outcome<()> {
    wall::close().ok_or(FailureReason::NotClosedOff)?;
    send(output, ready)?;
    write_down(queue, output, engine)
}

/// Turns the audio into text, piece by piece, until the recording ends.
fn write_down(queue: &Queue, output: &mut impl Write, mut engine: impl Engine) -> Outcome<()> {
    let (mut pieces, mut heard) = (Pieces::default(), 0);
    // Less than a window, from the end of the last audio.
    let mut rest = Zeroizing::new(Vec::with_capacity(2 * WINDOW));
    loop {
        let audio = match queue.next() {
            Next::Audio(audio) => audio,
            Next::End => break,
            Next::Broken => return Err(FailureReason::BadInput),
        };
        let mut samples = audio.as_chunks().0;
        while !samples.is_empty() {
            let (some, others) = samples.split_at(samples.len().min(WINDOW - rest.len()));
            rest.extend(some.iter().map(as_float));
            samples = others;
            if rest.len() == WINDOW {
                let is_speech = engine.is_speech(&rest);
                if let Some(piece) = pieces.add(&rest, is_speech) {
                    say(&mut engine, output, &piece, heard)?;
                }
                rest.zeroize();
            }
        }
        heard += audio.len() as u64 / 2;
        send(output, &progress(pieces.done(), heard))?;
    }
    let is_speech = engine.is_speech(&[&rest[..], &[0.0; WINDOW][rest.len()..]].concat());
    for piece in [pieces.add(&rest, is_speech), pieces.finish()].into_iter().flatten() {
        say(&mut engine, output, &piece, heard)?;
    }
    send(output, &progress(heard, heard))
}

/// Sends what was said in a piece. `heard` is how much audio was looked at completely.
fn say(
    engine: &mut impl Engine,
    output: &mut impl Write,
    piece: &Piece,
    heard: u64,
) -> Outcome<()> {
    let text = engine.write(&piece.samples);
    let end = piece.start + piece.samples.len() as u64;
    let (start_ms, end_ms) = (ms(piece.start), ms(end));
    match text {
        // The model gives marks alone for some noises.
        Some(text) if text.chars().any(char::is_alphanumeric) => {
            let text = text.trim().into();
            send(output, &Event::Segment(Segment { start_ms, end_ms, text }))?;
        }
        Some(_) => {}
        None => send(output, &Event::Lost { start_ms, end_ms })?,
    }
    // Dobby takes a long silence for a process that hangs.
    send(output, &progress(end, heard))
}

fn progress(done: u64, heard: u64) -> Event {
    Event::Progress { done_ms: ms(done), heard_ms: ms(heard) }
}

fn ms(samples: u64) -> u64 {
    samples * 1000 / u64::from(SAMPLE_RATE)
}

fn as_float(sample: &[u8; 2]) -> f32 {
    f32::from(i16::from_le_bytes(*sample)) / 32768.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use dobby_core::transcription::frame_header;

    #[test]
    fn it_checks_the_start_line_and_takes_nothing_after_it() {
        let line = serde_json::to_string(&Start::new("/models")).unwrap() + "\naudio";
        let mut input = line.as_bytes();
        assert_eq!(read_start(&mut input), Ok(Start::new("/models")));
        assert_eq!(input, b"audio");
        let old = &b"{\"version\":2,\"model\":\"/models\"}\n"[..];
        for wrong in [old, b"{}\n", b"", &[b'x'; 9000]] {
            assert_eq!(read_start(&mut &*wrong), Err(FailureReason::BadInput));
        }
    }

    /// Everything loud is speech, and its text is how loud it was.
    struct Loud;

    impl Engine for Loud {
        fn is_speech(&mut self, window: &[f32]) -> bool {
            window.iter().any(|sample| *sample != 0.0)
        }

        fn write(&mut self, samples: &[f32]) -> Option<String> {
            let loudest = samples.iter().copied().fold(0.0, f32::max);
            Some(if loudest == 0.25 { " - ".into() } else { format!(" {loudest}") })
        }
    }

    /// The events for this audio, sent in frames of this many samples.
    fn events(audio: &[i16], frame: usize) -> Vec<Event> {
        let (reader, mut writer) = std::io::pipe().unwrap();
        let queue = Queue::default();
        let mut output = vec![];
        std::thread::scope(|scope| {
            scope.spawn(|| queue.fill(reader).unwrap());
            scope.spawn(move || {
                for samples in audio.chunks(frame) {
                    let bytes: Vec<_> = samples.iter().flat_map(|it| it.to_le_bytes()).collect();
                    writer.write_all(&frame_header(&bytes).unwrap()).unwrap();
                    writer.write_all(&bytes).unwrap();
                }
                writer.write_all(&[0; 4]).unwrap();
            });
            write_down(&queue, &mut output, Loud).unwrap();
        });
        let lines = output.split(|byte| *byte == b'\n');
        lines.filter_map(|line| serde_json::from_slice(line).ok()).collect()
    }

    #[test]
    fn the_text_does_not_depend_on_how_the_audio_arrives() {
        let sound = |loudness, seconds: usize| vec![loudness; seconds * 16_000];
        let audio = [
            sound(0, 2),
            sound(16384, 1),
            sound(0, 1),
            sound(8192, 1),
            sound(0, 1),
            sound(4096, 1),
        ]
        .concat();
        for frame in [100, 16_000, 77_777] {
            let events = events(&audio, frame);
            let is_text = |event: &&Event| matches!(event, Event::Segment(_));
            let found: Vec<_> = events.iter().filter(is_text).collect();
            let [Event::Segment(first), Event::Segment(last)] = found[..] else { panic!() };
            // The one between has no words.
            assert_eq!((first.text.expose(), last.text.expose()), ("0.5", "0.125"));
            assert!((1450..=2000).contains(&first.start_ms), "{}", first.start_ms);
            assert!((3000..=3100).contains(&first.end_ms), "{}", first.end_ms);
            assert_eq!(last.end_ms, 7000);
            let end = Event::Progress { done_ms: 7000, heard_ms: 7000 };
            assert_eq!(events.last(), Some(&end));
            let done = events.iter().filter_map(|event| match event {
                Event::Progress { done_ms, .. } => Some(*done_ms),
                _ => None,
            });
            let done: Vec<_> = done.collect();
            assert!(done.is_sorted() && done.len() > audio.len() / frame);
        }
    }

    #[test]
    fn samples_keep_their_sign_and_size() {
        let samples = [0_i16, i16::MIN, 16384].map(|sample| as_float(&sample.to_le_bytes()));
        assert_eq!(samples, [0.0, -1.0, 0.5]);
    }
}
