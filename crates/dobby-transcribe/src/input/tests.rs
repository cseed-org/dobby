use super::*;
use dobby_core::transcription::frame_header;
use std::io::Write;

fn frame(audio: &[u8]) -> Vec<u8> {
    [&frame_header(audio).unwrap()[..], audio].concat()
}

/// What it holds after reading this, with the writer gone at the end.
fn after(bytes: &[u8]) -> (Result<(), Abandoned>, Queue) {
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(bytes).unwrap();
    drop(writer);
    let queue = Queue::default();
    (queue.fill(reader), queue)
}

#[test]
fn it_keeps_frames_in_order_until_the_end() {
    let here = STILL_HERE.to_le_bytes().to_vec();
    let (ended, queue) = after(&[frame(&[1, 2]), here, frame(&[3; 6]), frame(&[])].concat());
    assert_eq!(ended, Ok(()));
    assert!(matches!(queue.next(), Next::Audio(audio) if *audio == [1, 2]));
    assert!(matches!(queue.next(), Next::Audio(audio) if *audio == [3; 6]));
    assert!(matches!(queue.next(), Next::End));
    assert_eq!(queue.waiting().bytes, 0);
}

#[test]
fn it_notices_that_dobby_is_gone_or_sends_nonsense() {
    for cut in [&[][..], &[2, 0], &[4, 0, 0, 0, 1]] {
        assert_eq!(after(cut).0, Err(Abandoned), "{cut:?}");
    }
    for wrong in [3_u32, 30 * 32_000 + 2, STILL_HERE - 1] {
        let (ended, queue) = after(&wrong.to_le_bytes());
        assert_eq!(ended, Ok(()));
        assert!(matches!(queue.next(), Next::Broken), "{wrong}");
    }
}

#[test]
fn it_does_not_wait_forever_for_a_dobby_that_hangs() {
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(&frame(&[1, 2])).unwrap();
    let queue = Queue::new(MOST_BYTES, Duration::from_millis(20));
    assert_eq!(queue.fill(reader), Err(Abandoned));
    drop(writer);
}

#[test]
fn a_full_queue_does_not_outlive_dobby() {
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(&[frame(&[1; 8]), frame(&[2; 8])].concat()).unwrap();
    drop(writer);
    assert_eq!(Queue::new(10, MAX_QUIET).fill(reader), Err(Abandoned));
}

#[test]
fn when_too_much_waits_it_reads_no_further() {
    let (reader, mut writer) = std::io::pipe().unwrap();
    writer.write_all(&[frame(&[1; 8]), frame(&[2; 8]), frame(&[])].concat()).unwrap();
    let queue = Queue::new(10, MAX_QUIET);
    std::thread::scope(|scope| {
        let filling = scope.spawn(|| queue.fill(reader));
        while queue.waiting().bytes == 0 {
            std::thread::yield_now();
        }
        assert_eq!(queue.waiting().frames.len(), 1);
        assert!(!filling.is_finished());
        assert!(matches!(queue.next(), Next::Audio(audio) if *audio == [1; 8]));
        assert!(matches!(queue.next(), Next::Audio(audio) if *audio == [2; 8]));
        assert!(matches!(queue.next(), Next::End));
        assert_eq!(filling.join().unwrap(), Ok(()));
    });
}
