use super::*;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
};

const PLENTY: fn(&Path) -> Option<u64> = |_| Some(u64::MAX);

/// Sends files as GitHub does, and breaks off when told to.
#[derive(Clone, Default)]
struct Server(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    files: Vec<(&'static str, Vec<u8>)>,
    /// After how many bytes the next answers break off.
    cuts: VecDeque<usize>,
    ignores_ranges: bool,
    /// The file and its first byte, of each request.
    asked: Vec<(String, usize)>,
}

impl Server {
    async fn start(&self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = self.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                server.answer(stream).await;
            }
        });
        address
    }

    async fn answer(&self, mut stream: TcpStream) {
        let (mut request, mut buffer) = (vec![], [0; 1024]);
        while !request.ends_with(b"\r\n\r\n") {
            match stream.read(&mut buffer).await {
                Ok(length @ 1..) => request.extend_from_slice(&buffer[..length]),
                _ => return,
            }
        }
        let request = String::from_utf8(request).unwrap().to_lowercase();
        let (head, body) = self.find(&request);
        // Dobby may have hung up.
        let _ = stream.write_all(head.as_bytes()).await;
        let _ = stream.write_all(&body).await;
    }

    fn find(&self, request: &str) -> (String, Vec<u8>) {
        let mut state = self.0.lock().unwrap();
        let name = request.split(' ').nth(1).unwrap().trim_start_matches('/').to_owned();
        let from = request.split("bytes=").nth(1).and_then(|rest| rest.split('-').next());
        let from = from.map_or(0, |from| from.parse().unwrap());
        state.asked.push((name.clone(), from));
        let Some((_, file)) = state.files.iter().find(|(known, _)| *known == name) else {
            let head = "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n";
            return (head.to_owned(), vec![]);
        };
        let from = if state.ignores_ranges { 0 } else { from };
        let mut body = file[from..].to_vec();
        let (last, size, length) = (file.len() - 1, file.len(), body.len());
        let status = if from == 0 {
            "200 OK".to_owned()
        } else {
            format!("206 Partial Content\r\ncontent-range: bytes {from}-{last}/{size}")
        };
        if let Some(cut) = state.cuts.pop_front() {
            body.truncate(cut);
        }
        (
            format!("HTTP/1.1 {status}\r\ncontent-length: {length}\r\nconnection: close\r\n\r\n"),
            body,
        )
    }

    fn cut(&self, cuts: &[usize]) {
        self.0.lock().unwrap().cuts = cuts.iter().copied().collect();
    }

    fn asked(&self) -> Vec<(String, usize)> {
        std::mem::take(&mut self.0.lock().unwrap().asked)
    }
}

fn sum(bytes: &[u8]) -> String {
    copy(bytes, &mut io::sink(), bytes.len() as u64).unwrap().unwrap()
}

/// Bytes that hardly get smaller, and differ from file to file.
fn content(name: &str) -> Vec<u8> {
    let mut state = name.bytes().fold(7_u32, |state, byte| state * 31 % 65_521 + u32::from(byte));
    let next = || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 24) as u8
    };
    std::iter::repeat_with(next).take(3000).collect()
}

fn archive(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut archive =
        tar::Builder::new(bzip2::write::BzEncoder::new(vec![], bzip2::Compression::fast()));
    for (name, bytes) in files {
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        header.set_mode(0o600);
        archive.append_data(&mut header, format!("model/{name}"), &**bytes).unwrap();
    }
    archive.into_inner().unwrap().finish().unwrap()
}

/// A data folder, a small made-up model, and the server that has it.
struct Case {
    folder: tempfile::TempDir,
    server: Server,
    model: Model,
}

impl Case {
    async fn new() -> Self {
        let real = Model::parakeet();
        let names: Vec<_> = real.unpacked.iter().map(|part| part.name).collect();
        let mut files: Vec<_> = names.iter().map(|name| (*name, content(name))).collect();
        files.push(("test_wavs/0.wav", content("wav")));
        let (archive, detector) = (archive(&files), content(DETECTOR));
        let part = |name, bytes: &[u8]| Part::new(name, bytes.len() as u64, &sum(bytes));
        let server = Server::default();
        let model = Model {
            name: PARAKEET,
            address: server.start().await,
            archive: part(ARCHIVE, &archive),
            detector: part(DETECTOR, &detector),
            unpacked: names.into_iter().map(|name| part(name, &content(name))).collect(),
        };
        server.0.lock().unwrap().files = vec![(ARCHIVE, archive), (DETECTOR, detector)];
        Self { folder: tempfile::tempdir().unwrap(), server, model }
    }

    fn data(&self) -> &Path {
        self.folder.path()
    }

    async fn install(&self) -> Result<()> {
        self.model.install(self.data(), PLENTY, &mut |_| Ok(())).await
    }

    /// What is in the folder of the models.
    fn found(&self) -> Vec<String> {
        let name = |path: PathBuf| path.file_name().unwrap().to_str().unwrap().to_owned();
        let mut names: Vec<_> = inside(&self.data().join(FOLDER)).map(name).collect();
        names.sort();
        names
    }
}

/// One that works, but isn't the one for this version.
pub fn earlier_model(data_dir: &Path) -> PathBuf {
    let folder = data_dir.join(FOLDER).join("earlier");
    fs::create_dir_all(&folder).unwrap();
    for file in MODEL_FILES {
        fs::write(folder.join(file), "earlier").unwrap();
    }
    folder
}

/// Other bytes, but as many: only reading it tells.
pub fn damage_model(data_dir: &Path) {
    let file = folder(data_dir).join(MODEL_FILES[1]);
    let length = fs::read(&file).unwrap().len();
    fs::remove_file(&file).unwrap();
    fs::write(file, vec![b'?'; length]).unwrap();
}

/// For the tests of `setup`: a small model that can be had, or only the start of it.
pub async fn small_model(can_be_had: bool) -> Model {
    let case = Case::new().await;
    if !can_be_had {
        case.server.cut(&[1000, 0]);
    }
    case.model
}

#[tokio::test]
async fn it_comes_whole_and_is_asked_for_once() {
    let case = Case::new().await;
    assert!(!is_installed(case.data()));
    case.install().await.unwrap();
    assert!(is_installed(case.data()));
    let folder = folder(case.data());
    for name in MODEL_FILES {
        assert_eq!(fs::read(folder.join(name)).unwrap(), content(name), "{name}");
        let permissions = fs::metadata(folder.join(name)).unwrap().permissions();
        assert!(permissions.readonly(), "{name}");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&permissions) & 0o777, 0o444);
    }
    assert_eq!(inside(&folder).count(), MODEL_FILES.len(), "only what Dobby needs");
    assert_eq!(case.found(), [PARAKEET]);
    assert_eq!(case.server.asked(), [(ARCHIVE.to_owned(), 0), (DETECTOR.to_owned(), 0)]);

    case.install().await.unwrap();
    assert_eq!(case.server.asked(), []);
}

#[tokio::test]
async fn after_a_break_it_goes_on_where_it_was() {
    let case = Case::new().await;
    // The second time, nothing comes any more.
    case.server.cut(&[1000, 500, 0]);
    let error = case.install().await.unwrap_err();
    assert!(error.user_text().contains("goes on where it stopped"), "{}", error.user_text());
    assert!(!is_installed(case.data()));
    let starts =
        |asked: Vec<(String, usize)>| asked.iter().map(|(_, from)| *from).collect::<Vec<_>>();
    assert_eq!(starts(case.server.asked()), [0, 1000, 1500]);

    case.install().await.unwrap();
    assert_eq!(starts(case.server.asked()), [1500, 0]);
    assert!(is_installed(case.data()));
    assert_eq!(case.found(), [PARAKEET]);
}

#[tokio::test]
async fn a_server_that_can_only_send_all_of_it_does_that() {
    let case = Case::new().await;
    case.server.0.lock().unwrap().ignores_ranges = true;
    case.server.cut(&[1000]);
    case.install().await.unwrap();
    assert!(is_installed(case.data()));
}

#[tokio::test]
async fn nothing_with_a_wrong_checksum_is_used() {
    let mut case = Case::new().await;
    let right = case.model.archive.sum.clone();
    let earlier = earlier_model(case.data());

    // The download itself. It is deleted, because going on with it could never work.
    case.model.archive.sum = sum(b"other");
    let error = case.install().await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert_eq!(case.found(), ["earlier"]);

    // A file in the archive, one that is too long, and the detector.
    case.model.archive.sum = right;
    let part = case.model.unpacked[1].sum.clone();
    case.model.unpacked[1].sum = sum(b"other");
    assert_eq!(case.install().await.unwrap_err().kind(), ErrorKind::InvalidInput);
    case.model.unpacked[1].sum = part;
    case.model.unpacked[1].bytes -= 1;
    assert_eq!(case.install().await.unwrap_err().kind(), ErrorKind::InvalidInput);
    case.model.unpacked[1].bytes += 1;
    let detector = case.model.detector.sum.clone();
    case.model.detector.sum = sum(b"other");
    assert_eq!(case.install().await.unwrap_err().kind(), ErrorKind::InvalidInput);

    // Until all is right, the earlier one stays in use. Then it goes.
    assert_eq!(folder(case.data()), earlier);
    case.model.detector.sum = detector;
    case.install().await.unwrap();
    assert_eq!(case.found(), [PARAKEET]);
    assert_eq!(folder(case.data()), case.data().join(FOLDER).join(PARAKEET));
}

#[tokio::test]
async fn an_archive_without_one_of_the_files_or_too_long_is_refused() {
    let mut case = Case::new().await;
    case.model.unpacked.push(Part::new("missing.onnx", 1, ""));
    assert_eq!(case.install().await.unwrap_err().kind(), ErrorKind::InvalidInput);
    case.model.unpacked.pop();

    remove(case.data()).unwrap();
    case.model.archive.bytes -= 1;
    assert_eq!(case.install().await.unwrap_err().kind(), ErrorKind::InvalidInput);
    assert!(!is_installed(case.data()));
}

#[tokio::test]
async fn without_enough_disk_space_nothing_is_downloaded() {
    let case = Case::new().await;
    let mut said = String::new();
    let mut say = |text: &str| -> Result<()> {
        said.push_str(text);
        Ok(())
    };
    let little = |_: &Path| Some(SPARE);
    let error = case.model.install(case.data(), little, &mut say).await.unwrap_err();
    assert!(error.user_text().contains("too little disk space"), "{}", error.user_text());
    assert!(said.contains("there are 500 MB"), "{said}");
    assert_eq!(case.server.asked(), []);
    // A system that doesn't tell is no reason to refuse.
    case.model.install(case.data(), |_| None, &mut |_| Ok(())).await.unwrap();
}

/// Someone else can fill the disk meanwhile.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_disk_that_gets_full_is_named() {
    let case = Case::new().await;
    let home = case.data().join(FOLDER);
    fs::create_dir(&home).unwrap();
    let part = home.join(format!("{PARAKEET}.part"));
    std::os::unix::fs::symlink("/dev/full", &part).unwrap();
    let error = case.install().await.unwrap_err();
    assert!(error.user_text().contains("The disk is full"), "{}", error.user_text());
    assert!(!is_installed(case.data()));
    fs::remove_file(part).unwrap();
    case.install().await.unwrap();
}

#[tokio::test]
async fn doctor_finds_what_is_wrong_with_the_files() {
    let case = Case::new().await;
    let look = |sums| case.model.look(case.data(), sums);
    assert_eq!(look(true), Found::Nothing);
    case.server.cut(&[1000, 0]);
    case.install().await.unwrap_err();
    assert_eq!(look(true), Found::Unfinished);
    let earlier = earlier_model(case.data());
    assert_eq!(look(true), Found::Earlier);
    case.install().await.unwrap();
    assert!(!earlier.exists());
    assert_eq!((look(false), look(true)), (Found::Right, Found::Right));

    damage_model(case.data());
    assert_eq!((look(false), look(true)), (Found::Right, Found::Damaged(MODEL_FILES[1])));
    fs::write(folder(case.data()).join(MODEL_FILES[1]), "short").unwrap();
    assert_eq!(look(false), Found::Damaged(MODEL_FILES[1]));
}

#[tokio::test]
async fn it_can_be_removed_but_not_under_another_setup() {
    let case = Case::new().await;
    assert!(!remove(case.data()).unwrap());
    case.install().await.unwrap();
    let other = lock(case.data()).unwrap();
    assert_eq!(remove(case.data()).unwrap_err().kind(), ErrorKind::Conflict);
    assert_eq!(case.install().await.unwrap_err().kind(), ErrorKind::Conflict);
    assert!(is_installed(case.data()));
    drop(other);
    assert!(remove(case.data()).unwrap());
    assert!(!is_installed(case.data()) && !case.data().join(FOLDER).exists());
}

#[test]
fn it_is_the_model_that_the_tests_run_with() {
    let script = include_str!("../../../../scripts/speech.sh");
    let model = Model::parakeet();
    assert!(script.contains(&format!("\nmodel={}\n", ARCHIVE.trim_end_matches(".tar.bz2"))));
    assert!(script.contains(&model.archive.sum) && script.contains(&model.detector.sum));
    let releases = RELEASES.trim_end_matches("/asr-models");
    assert!(script.contains(&format!("\nreleases={releases}\n")));
    let mut names: Vec<_> = model.unpacked.iter().map(|part| part.name).collect();
    names.push(model.detector.name);
    names.sort_unstable();
    let mut needed = MODEL_FILES;
    needed.sort_unstable();
    assert_eq!(names, needed);
}
