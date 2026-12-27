use dobby_app::connectors::{
    actions,
    client::{Clients, Composio, Luma},
};
use dobby_core::{
    Error, ErrorKind, Result, SecretString,
    ports::connectors::{ConnectionStatus, ConnectorCall, Connectors, Service},
};
use dobby_testkit::{contract, fakes::FakeConnectors};
use serde_json::{Value, json};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{
        body_json, body_partial_json, header, method, path, query_param, query_param_is_missing,
    },
};

const KEY: &str = "synthetic-key";

#[tokio::test]
async fn the_fake_keeps_the_contract() {
    let fake = FakeConnectors::default();
    fake.edit(|state| {
        state.statuses.insert(Service::Notion, ConnectionStatus::Connected);
        state.statuses.insert(Service::LinkedIn, ConnectionStatus::Expired);
        state.answers.push_back(json!({"ok": true}));
    });
    contract::connectors(&fake).await;
}

fn composio(server: &MockServer) -> Clients {
    let key = SecretString::from(KEY);
    Clients::new(Some(Composio::new(&key, Some(&server.uri())).unwrap()), None)
}

fn luma(server: &MockServer) -> Clients {
    let key = SecretString::from(KEY);
    Clients::new(None, Some(Luma::new(&key, Some(&server.uri())).unwrap()))
}

fn account(toolkit: &str, id: &str, status: &str) -> Value {
    json!({
        "id": id, "status": status, "is_disabled": false, "toolkit": {"slug": toolkit},
        "auth_config": {"id": "ac_1", "is_disabled": false},
    })
}

/// Mounts the accounts Composio lists for a toolkit.
async fn accounts(server: &MockServer, toolkit: &str, items: Value) {
    let page = json!({"items": items, "next_cursor": null});
    Mock::given(method("GET"))
        .and(path("/connected_accounts"))
        .and(query_param("toolkit_slugs", toolkit))
        .and(query_param("user_ids", "dobby"))
        .and(header("x-api-key", KEY))
        .respond_with(ResponseTemplate::new(200).set_body_json(page))
        .mount(server)
        .await;
}

fn executed(action: &str) -> wiremock::MockBuilder {
    Mock::given(method("POST")).and(path(format!("/tools/execute/{action}")))
}

async fn call(port: &Clients, service: Service, action: &'static str) -> Result<Value> {
    port.call(&ConnectorCall { service, action, arguments: json!({"query": "picnic"}) }).await
}

fn may_have_happened(error: &Error) -> bool {
    !error.kind().had_no_effect()
}

#[tokio::test]
async fn composio_keeps_the_contract() {
    let server = MockServer::start().await;
    accounts(&server, "notion", json!([account("notion", "ca_1", "ACTIVE")])).await;
    accounts(&server, "linkedin", json!([account("linkedin", "ca_2", "EXPIRED")])).await;
    let answer =
        json!({"data": {"ok": true}, "error": null, "successful": true, "log_id": "log_1"});
    // The account and the version are named, so Composio chooses neither.
    let sent = json!({
        "user_id": "dobby", "connected_account_id": "ca_1", "version": "20261211_00",
        "arguments": {"query": "picnic"},
    });
    executed(actions::notion::SEARCH)
        .and(header("x-api-key", KEY))
        .and(body_json(sent))
        .respond_with(ResponseTemplate::new(200).set_body_json(answer))
        .expect(1)
        .mount(&server)
        .await;
    executed(actions::notion::CREATE_PAGE)
        .respond_with(ResponseTemplate::new(504))
        .expect(1)
        .mount(&server)
        .await;
    contract::connectors(&composio(&server)).await;
}

#[tokio::test]
async fn the_best_account_decides_and_unusable_ones_do_not_count() {
    let disabled = json!({
        "id": "ca_3", "status": "ACTIVE", "is_disabled": true, "toolkit": {"slug": "notion"},
        "auth_config": {"is_disabled": false},
    });
    let disabled_setup = json!({
        "id": "ca_4", "status": "ACTIVE", "is_disabled": false, "toolkit": {"slug": "notion"},
        "auth_config": {"is_disabled": true},
    });
    let expired = account("notion", "ca_1", "EXPIRED");
    use ConnectionStatus::*;
    for (items, status) in [
        (json!([]), NotConnected),
        (json!([expired, account("notion", "ca_2", "ACTIVE")]), Connected),
        (json!([account("notion", "ca_2", "INITIATED"), expired]), Expired),
        (json!([account("notion", "ca_2", "REVOKED")]), NotConnected),
        (json!([disabled, disabled_setup]), NotConnected),
        // Composio should not list it here, but if it does, it is not Notion's.
        (json!([account("gmail", "ca_5", "ACTIVE")]), NotConnected),
    ] {
        let server = MockServer::start().await;
        accounts(&server, "notion", items.clone()).await;
        assert_eq!(composio(&server).status(Service::Notion).await.unwrap(), status, "{items}");
    }
}

#[tokio::test]
async fn an_account_on_a_later_page_is_found_and_paging_ends() {
    let server = MockServer::start().await;
    let page = |items: Value, next: &str| {
        ResponseTemplate::new(200).set_body_json(json!({"items": items, "next_cursor": next}))
    };
    let list = || Mock::given(method("GET")).and(path("/connected_accounts"));
    list()
        .and(query_param("toolkit_slugs", "notion"))
        .and(query_param_is_missing("cursor"))
        .respond_with(page(json!([]), "two"))
        .expect(1)
        .mount(&server)
        .await;
    list()
        .and(query_param("toolkit_slugs", "notion"))
        .and(query_param("cursor", "two"))
        .respond_with(page(json!([account("notion", "ca_1", "ACTIVE")]), ""))
        .expect(1)
        .mount(&server)
        .await;
    // This one never ends.
    list()
        .and(query_param("toolkit_slugs", "linkedin"))
        .respond_with(page(json!([]), "again"))
        .expect(10)
        .mount(&server)
        .await;
    let port = composio(&server);
    assert_eq!(port.status(Service::Notion).await.unwrap(), ConnectionStatus::Connected);
    assert_eq!(port.status(Service::LinkedIn).await.unwrap(), ConnectionStatus::NotConnected);
}

#[tokio::test]
async fn a_reported_failure_of_a_change_is_not_taken_for_nothing_happened() {
    let server = MockServer::start().await;
    accounts(&server, "linkedin", json!([account("linkedin", "ca_1", "ACTIVE")])).await;
    let failed =
        json!({"data": {}, "error": "synthetic words", "successful": false, "log_id": "l"});
    for action in [actions::linkedin::POST, actions::linkedin::ACCOUNT] {
        let answer = ResponseTemplate::new(200).set_body_json(failed.clone());
        executed(action).respond_with(answer).expect(1).mount(&server).await;
    }
    let port = composio(&server);
    let error = call(&port, Service::LinkedIn, actions::linkedin::POST).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsure);
    assert!(!format!("{error} {}", error.user_text()).contains("synthetic"));
    let error = call(&port, Service::LinkedIn, actions::linkedin::ACCOUNT).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unavailable);
}

#[tokio::test]
async fn a_change_that_composio_refused_may_still_have_been_made() {
    for (status, read) in [
        (400, ErrorKind::InvalidInput),
        (403, ErrorKind::NotAllowed),
        (413, ErrorKind::InvalidInput),
        (429, ErrorKind::RateLimited),
    ] {
        let server = MockServer::start().await;
        accounts(&server, "googledocs", json!([account("googledocs", "ca_1", "ACTIVE")])).await;
        for action in [actions::docs::CREATE, actions::docs::READ] {
            let answer = ResponseTemplate::new(status);
            executed(action).respond_with(answer).expect(1).mount(&server).await;
        }
        let port = composio(&server);
        let error = call(&port, Service::GoogleDocs, actions::docs::CREATE).await.unwrap_err();
        assert!(may_have_happened(&error) && !error.kind().may_pass(), "{status}");
        let error = call(&port, Service::GoogleDocs, actions::docs::READ).await.unwrap_err();
        assert_eq!(error.kind(), read, "{status}");
    }
}

#[test]
fn a_key_never_goes_to_an_address_that_others_can_read() {
    let key = SecretString::from("synthetic");
    for (address, is_private) in [
        ("https://connector.example.org", true),
        ("http://127.0.0.1:1", true),
        ("http://connector.example.org", false),
        ("connector.example.org", false),
    ] {
        assert_eq!(Composio::new(&key, Some(address)).is_ok(), is_private, "{address}");
        assert_eq!(Luma::new(&key, Some(address)).is_ok(), is_private, "{address}");
    }
}

#[tokio::test]
async fn a_key_composio_refuses_has_to_be_replaced() {
    for status in [401, 403] {
        let server = MockServer::start().await;
        let answer = ResponseTemplate::new(status);
        Mock::given(method("GET")).respond_with(answer).mount(&server).await;
        let port = composio(&server);
        assert_eq!(port.status(Service::Notion).await.unwrap(), ConnectionStatus::Expired);
        for action in [actions::notion::SEARCH, actions::notion::CREATE_PAGE] {
            let error = call(&port, Service::Notion, action).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::NotConfigured);
            assert!(error.user_text().contains("expired"), "{}", error.user_text());
        }
    }
}

#[tokio::test]
async fn a_status_is_asked_for_once_a_minute() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(query_param("toolkit_slugs", "notion"))
        .respond_with(ResponseTemplate::new(503))
        .expect(2)
        .mount(&server)
        .await;
    let port = composio(&server);
    for _ in 0..3 {
        let error = port.status(Service::Notion).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Unavailable);
    }
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(61)).await;
    tokio::time::resume();
    assert!(port.status(Service::Notion).await.is_err());
}

#[tokio::test]
async fn a_slow_status_is_not_waited_for() {
    let server = MockServer::start().await;
    let slow = ResponseTemplate::new(200).set_delay(std::time::Duration::from_secs(60));
    Mock::given(method("GET")).respond_with(slow).mount(&server).await;
    let port = composio(&server);
    // Time jumps ahead while the program waits.
    tokio::time::pause();
    let before = tokio::time::Instant::now();
    assert_eq!(port.status(Service::Notion).await.unwrap_err().kind(), ErrorKind::Timeout);
    assert!(before.elapsed() < std::time::Duration::from_secs(10));
}

/// Written out again, so that a slip in the list is noticed.
#[tokio::test]
async fn every_action_goes_to_its_service_by_name_and_version() {
    let server = MockServer::start().await;
    let expected = [
        (Service::Notion, "notion", "20261211_00", "NOTION_SEARCH_NOTION_PAGE"),
        (Service::Notion, "notion", "20261211_00", "NOTION_FETCH_ROW"),
        (Service::Notion, "notion", "20261211_00", "NOTION_GET_PAGE_MARKDOWN"),
        (Service::Notion, "notion", "20261211_00", "NOTION_CREATE_NOTION_PAGE"),
        (Service::Notion, "notion", "20261211_00", "NOTION_APPEND_TEXT_BLOCKS"),
        (Service::GoogleDrive, "googledrive", "20261208_00", "GOOGLEDRIVE_FIND_FILE"),
        (Service::GoogleDrive, "googledrive", "20261208_00", "GOOGLEDRIVE_GET_FILE_METADATA"),
        (Service::GoogleDrive, "googledrive", "20261208_00", "GOOGLEDRIVE_LIST_PERMISSIONS"),
        (Service::GoogleDrive, "googledrive", "20261208_00", "GOOGLEDRIVE_CREATE_FOLDER"),
        (Service::GoogleDrive, "googledrive", "20261208_00", "GOOGLEDRIVE_MOVE_FILE"),
        (Service::GoogleDrive, "googledrive", "20261208_00", "GOOGLEDRIVE_TRASH_FILE"),
        (Service::GoogleDrive, "googledrive", "20261208_00", "GOOGLEDRIVE_CREATE_PERMISSION"),
        (Service::GoogleDocs, "googledocs", "20261214_00", "GOOGLEDOCS_GET_DOCUMENT_PLAINTEXT"),
        (Service::GoogleDocs, "googledocs", "20261214_00", "GOOGLEDOCS_CREATE_DOCUMENT"),
        (Service::GoogleDocs, "googledocs", "20261214_00", "GOOGLEDOCS_INSERT_TEXT_ACTION"),
        (Service::GoogleDocs, "googledocs", "20261214_00", "GOOGLEDOCS_REPLACE_ALL_TEXT"),
        (Service::Instagram, "instagram", "20261211_00", "INSTAGRAM_GET_USER_INFO"),
        (Service::Instagram, "instagram", "20261211_00", "INSTAGRAM_GET_IG_USER_MEDIA"),
        (Service::Instagram, "instagram", "20261211_00", "INSTAGRAM_POST_IG_USER_MEDIA"),
        (Service::Instagram, "instagram", "20261211_00", "INSTAGRAM_POST_IG_USER_MEDIA_PUBLISH"),
        (Service::Instagram, "instagram", "20261211_00", "INSTAGRAM_LIST_ALL_CONVERSATIONS"),
        (Service::Instagram, "instagram", "20261211_00", "INSTAGRAM_LIST_ALL_MESSAGES"),
        (Service::Instagram, "instagram", "20261211_00", "INSTAGRAM_SEND_TEXT_MESSAGE"),
        (Service::LinkedIn, "linkedin", "20261210_00", "LINKEDIN_GET_MY_INFO"),
        (Service::LinkedIn, "linkedin", "20261210_00", "LINKEDIN_CREATE_LINKED_IN_POST"),
    ];
    for toolkit in ["notion", "googledrive", "googledocs", "instagram", "linkedin"] {
        accounts(&server, toolkit, json!([account(toolkit, toolkit, "ACTIVE")])).await;
    }
    let port = composio(&server);
    for (service, toolkit, version, action) in expected {
        let sent = json!({"connected_account_id": toolkit, "version": version});
        let answer = json!({"data": {}, "successful": true});
        executed(action)
            .and(body_partial_json(sent))
            .respond_with(ResponseTemplate::new(200).set_body_json(answer))
            .expect(1)
            .mount(&server)
            .await;
        call(&port, service, action).await.unwrap_or_else(|error| panic!("{action}: {error}"));
    }
}

#[tokio::test]
async fn a_failure_before_the_change_was_sent_changed_nothing() {
    let server = MockServer::start().await;
    let list = Mock::given(method("GET")).and(path("/connected_accounts"));
    list.respond_with(ResponseTemplate::new(503)).expect(3).mount(&server).await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200))
        .expect(0)
        .mount(&server)
        .await;
    let port = composio(&server);
    let error = call(&port, Service::LinkedIn, actions::linkedin::POST).await.unwrap_err();
    assert!(error.kind().had_no_effect());
    assert!(error.user_text().contains("nothing was changed"));
    let error = call(&port, Service::LinkedIn, actions::linkedin::ACCOUNT).await.unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unavailable);
    // Not known is not the same as not connected.
    assert_eq!(port.status(Service::LinkedIn).await.unwrap_err().kind(), ErrorKind::Unavailable);
}

#[tokio::test]
async fn luma_is_asked_directly() {
    let server = MockServer::start().await;
    let ok = || ResponseTemplate::new(200).set_body_json(json!({"entries": []}));
    let given = |verb, place: &str| {
        Mock::given(method(verb)).and(path(place)).and(header("x-luma-api-key", KEY))
    };
    given("GET", "/v1/api-keys/get-self").respond_with(ok()).mount(&server).await;
    given("GET", actions::luma::EVENTS)
        .and(query_param("query", "picnic"))
        .respond_with(ok())
        .expect(1)
        .mount(&server)
        .await;
    given("POST", actions::luma::INVITE)
        .and(body_json(json!({"query": "picnic"})))
        .respond_with(ResponseTemplate::new(500))
        .expect(1)
        .mount(&server)
        .await;
    let port = luma(&server);
    assert_eq!(port.status(Service::Luma).await.unwrap(), ConnectionStatus::Connected);
    assert_eq!(port.status(Service::Notion).await.unwrap(), ConnectionStatus::NotConnected);
    call(&port, Service::Luma, actions::luma::EVENTS).await.unwrap();
    // Written out again, so that a slip in the list is noticed.
    for (verb, place) in
        [("GET", "/v1/events/guests/get"), ("POST", "/v1/events/guests/update-status")]
    {
        given(verb, place).respond_with(ok()).expect(1).mount(&server).await;
        call(&port, Service::Luma, place).await.unwrap();
    }
    let lost = call(&port, Service::Luma, actions::luma::INVITE).await.unwrap_err();
    assert!(may_have_happened(&lost));
}

#[tokio::test]
async fn a_key_luma_refuses_has_to_be_replaced() {
    let server = MockServer::start().await;
    let refused = ResponseTemplate::new(401).set_body_string("synthetic words");
    Mock::given(method("GET")).respond_with(refused).mount(&server).await;
    let port = luma(&server);
    assert_eq!(port.status(Service::Luma).await.unwrap(), ConnectionStatus::Expired);
    let error = call(&port, Service::Luma, actions::luma::EVENTS).await.unwrap_err();
    assert!(error.user_text().contains("expired"), "{}", error.user_text());

    let server = MockServer::start().await;
    Mock::given(method("GET")).respond_with(ResponseTemplate::new(500)).mount(&server).await;
    assert!(luma(&server).status(Service::Luma).await.is_err());
}

#[tokio::test]
async fn a_key_that_cannot_be_sent_is_refused_without_showing_it() {
    let key = SecretString::from("synthetic\nkey");
    let errors = [Composio::new(&key, None).err(), Luma::new(&key, None).err()];
    for error in errors.map(Option::unwrap) {
        assert_eq!(error.kind(), ErrorKind::NotConfigured);
        assert!(!format!("{error:?}").contains("synthetic"));
    }
}
