use super::*;

const fn seconds(count: u64) -> Duration {
    Duration::from_secs(count)
}

#[test]
fn a_write_waits_as_long_as_it_was_told() {
    assert_eq!(next_wait(2, seconds(0), Some(seconds(1))), Some(seconds(1)));
    assert_eq!(next_wait(1, seconds(3), None), Some(USUAL_WAIT));
}

#[test]
fn nobody_waits_after_the_last_try() {
    assert_eq!(next_wait(0, seconds(0), Some(seconds(1))), None);
    assert_eq!(next_wait(0, seconds(0), None), None);
}

#[test]
fn all_tries_share_one_deadline() {
    assert_eq!(next_wait(1, seconds(40), Some(seconds(5))), Some(seconds(5)));
    assert_eq!(next_wait(1, seconds(40), Some(seconds(6))), None);
    assert_eq!(next_wait(2, seconds(0), Some(seconds(3600))), None);
    assert_eq!(next_wait(2, seconds(1), Some(Duration::MAX)), None);
}

#[tokio::test]
async fn a_write_waits_only_so_long_for_an_answer_and_is_then_sent_once_more() {
    use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};
    let server = MockServer::start().await;
    let late = ResponseTemplate::new(200).set_delay(seconds(30));
    Mock::given(any()).respond_with(late).expect(2).mount(&server).await;
    let connection = Connection {
        url: server.uri(),
        token: "synthetic".into(),
        access: None,
        version: "1.0.0".into(),
    };
    let http = Http::new(Duration::from_millis(100)).unwrap();
    let client = Client {
        http: http.clone(),
        uploads: http,
        limits: Limits::new(Arc::new(NoClock)),
        connection: Some(Ready::new(&connection).unwrap()),
        pause: Duration::ZERO,
    };
    let by = Approved::new(UserId::new(1), "synthetic-key");
    let error = client.submit_purchase(by, "r1").await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsure);
}

struct NoClock;

impl Clock for NoClock {
    fn now(&self) -> jiff::Timestamp {
        jiff::Timestamp::UNIX_EPOCH
    }
}
