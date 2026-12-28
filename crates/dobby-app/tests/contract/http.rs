//! What the shared HTTP client makes of answers, which every client builds on.

use dobby_app::http::{Downloads, Http};
use dobby_core::{Error, ErrorKind, Result};
use reqwest::Method;
use serde_json::{Value, json};
use std::time::Duration;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

async fn send(http: &Http, verb: Method, url: String) -> Result<Value> {
    let request = http.request(verb, &url).bearer_auth("synthetic").json(&json!({"a": 1}));
    Http::json("testing", request).await
}

const LIMIT: Duration = Duration::from_secs(5);

fn http() -> Http {
    Http::new(LIMIT).unwrap()
}

#[tokio::test]
async fn each_status_has_its_kind_and_no_error_quotes_the_answer() {
    use ErrorKind::*;
    for (status, kind) in [
        (400, InvalidInput),
        (401, NotConfigured),
        (403, NotAllowed),
        (404, NotFound),
        (409, Conflict),
        (412, Conflict),
        (422, InvalidInput),
        (429, RateLimited),
        (408, Timeout),
        (500, Unavailable),
        (503, Unavailable),
        (504, Timeout),
    ] {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(status).set_body_string("synthetic secret");
        Mock::given(method("POST")).respond_with(answer).expect(1).mount(&server).await;
        let error = send(&http(), Method::POST, server.uri()).await.unwrap_err();
        assert_eq!(error.kind(), kind, "{status}");
        assert!(!error.to_string().contains("synthetic"));
    }
}

#[tokio::test]
async fn a_result_elsewhere_is_fetched_and_a_write_is_never_sent_twice() {
    let server = MockServer::start().await;
    let to =
        |status: u16, place: &str| ResponseTemplate::new(status).insert_header("location", place);
    let answer = ResponseTemplate::new(200).set_body_json(json!({"id": 7}));
    let mounts = [
        ("POST", "/start", to(303, "/wait"), 1),
        ("GET", "/wait", to(303, "/result"), 1),
        ("GET", "/result", answer.clone(), 1),
        ("POST", "/moved", to(307, "/other"), 1),
        ("POST", "/moved-too", to(302, "/other"), 1),
        ("POST", "/away", to(303, "http://localhost:1/result"), 1),
        ("POST", "/other", answer.clone(), 0),
        ("GET", "/other", answer, 0),
        ("POST", "/loop", to(303, "/loop"), 1),
    ];
    for (verb, place, response, times) in mounts {
        let mock = Mock::given(method(verb)).and(path(place)).respond_with(response);
        mock.expect(times).mount(&server).await;
    }
    Mock::given(method("GET"))
        .and(path("/loop"))
        .respond_with(to(303, "/loop"))
        .mount(&server)
        .await;
    let http = Http::following_results(LIMIT).unwrap();
    let post = async |place: &str| send(&http, Method::POST, server.uri() + place).await;
    assert_eq!(post("/start").await.unwrap(), json!({"id": 7}));
    for place in ["/moved", "/moved-too", "/away", "/loop"] {
        let error = post(place).await.unwrap_err();
        assert!(!error.kind().had_no_effect(), "{place}: {error}");
    }
}

#[tokio::test]
async fn an_accepted_write_never_counts_as_undone_whatever_comes_after() {
    let result = |status| ResponseTemplate::new(status);
    let late = result(200).set_delay(Duration::from_secs(60));
    let broken = result(200).set_body_string("not JSON");
    let answers = [401, 404, 410, 429, 500].map(result).into_iter().chain([late, broken]);
    for (number, answer) in answers.enumerate() {
        let server = MockServer::start().await;
        let moved = result(303).insert_header("location", "/result");
        Mock::given(method("POST")).respond_with(moved.clone()).expect(2).mount(&server).await;
        let fetched = Mock::given(method("GET")).and(path("/result")).respond_with(answer);
        fetched.expect(1).mount(&server).await;
        let list = Mock::given(method("GET")).and(path("/list")).respond_with(moved);
        list.expect(1).mount(&server).await;

        // Whether the client goes on to the result or not.
        let limit = Duration::from_secs(2);
        for http in [Http::new(limit), Http::following_results(limit)] {
            let error = send(&http.unwrap(), Method::POST, server.uri()).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Unsure, "answer {number}: {error}");
            assert!(!error.kind().had_no_effect() && !error.kind().may_pass());
        }
        // Reading changes nothing, so it can be tried again.
        let error = send(&http(), Method::GET, server.uri() + "/list").await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unavailable);
    }
}

#[tokio::test]
async fn a_lost_or_broken_answer_may_have_had_an_effect() {
    let server = MockServer::start().await;
    let late = ResponseTemplate::new(200).set_delay(Duration::from_secs(60));
    Mock::given(path("/late")).respond_with(late).mount(&server).await;
    let broken = ResponseTemplate::new(200).set_body_string("{\"a\": synthetic");
    Mock::given(path("/broken")).respond_with(broken).mount(&server).await;
    let big = ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 2000]);
    Mock::given(path("/big")).respond_with(big).mount(&server).await;

    let impatient = Http::new(Duration::from_millis(200)).unwrap();
    let error = send(&impatient, Method::POST, server.uri() + "/late").await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Timeout);
    let error = send(&http(), Method::POST, server.uri() + "/broken").await.unwrap_err();
    assert!(!error.kind().had_no_effect() && !error.to_string().contains("synthetic"));

    let get = |limit| {
        let request = http().request(Method::GET, &(server.uri() + "/big"));
        async move { Http::bytes("testing", request, limit).await }
    };
    assert_eq!(get(2000).await.unwrap().len(), 2000);
    assert!(get(1999).await.is_err());
    let nobody: Error = send(&http(), Method::POST, "http://127.0.0.1:1".into()).await.unwrap_err();
    assert_eq!(nobody.kind(), ErrorKind::Unavailable);
}

#[tokio::test]
async fn a_request_sent_without_the_helpers_does_not_panic() {
    let server = MockServer::start().await;
    let moved = ResponseTemplate::new(303).insert_header("location", "/result");
    Mock::given(path("/start")).respond_with(moved).mount(&server).await;
    Mock::given(path("/result")).respond_with(ResponseTemplate::new(200)).mount(&server).await;
    let http = Http::following_results(LIMIT).unwrap();
    let response = http.request(Method::POST, &(server.uri() + "/start")).send().await;
    assert_eq!(response.unwrap().status(), 200);
}

#[tokio::test]
async fn a_download_goes_on_from_a_byte_and_never_to_an_unprotected_address() {
    let server = MockServer::start().await;
    let to = |place: &str| ResponseTemplate::new(302).insert_header("location", place);
    let rest = ResponseTemplate::new(206)
        .insert_header("content-range", "bytes 5-8/9")
        .set_body_string("rest");
    let mounts = [
        ("/file", to("/there")),
        ("/there", rest),
        ("/plain", to("http://files.example.org/file")),
        ("/circle", to("/circle")),
        ("/odd", ResponseTemplate::new(206).set_body_string("rest")),
    ];
    for (place, answer) in mounts {
        Mock::given(path(place)).respond_with(answer).mount(&server).await;
    }
    let files = Downloads::new().unwrap();
    let open =
        async |place: &str| files.open("testing", &format!("{}{place}", server.uri()), 5).await;
    let mut download = open("/file").await.unwrap();
    assert_eq!(download.starts_at, 5);
    assert_eq!(download.chunk().await.unwrap().unwrap().as_ref(), b"rest");
    assert!(download.chunk().await.unwrap().is_none());
    let asked = server.received_requests().await.unwrap();
    assert!(asked.iter().all(|request| request.headers["range"] == "bytes=5-"));

    for place in ["/plain", "/circle"] {
        let error = open(place).await.err().unwrap();
        assert!(error.to_string().contains("code 302"), "{place}: {error}");
    }
    assert_eq!(open("/odd").await.err().unwrap().kind(), ErrorKind::Unavailable);
}
