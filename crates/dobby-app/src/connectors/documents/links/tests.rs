use super::*;
use dobby_core::ErrorKind;

#[test]
fn a_link_names_a_document_by_its_id() {
    const FILE: &str = "1synthetic-File_ID";
    for link in [
        "https://docs.google.com/document/d/1synthetic-File_ID/edit?tab=t.0#heading=h.1",
        "https://docs.google.com/spreadsheets/u/0/d/1synthetic-File_ID/edit",
        "<https://drive.google.com/file/d/1synthetic-File_ID/view?usp=sharing>",
        "https://drive.google.com/drive/u/1/folders/1synthetic-File_ID",
        "HTTPS://drive.google.com/open?id=1synthetic-File_ID",
    ] {
        assert_eq!(named_by(link).unwrap(), Some((Place::Google, FILE.into())), "{link}");
    }
    const PAGE: &str = "59833787-2cf9-4fdf-8782-e53db20768a5";
    for link in [
        "https://www.notion.so/club/Plan-for-May-598337872cf94fdf8782e53db20768a5?pvs=4",
        "https://app.notion.com/598337872CF94FDF8782E53DB20768A5",
        "https://club.notion.site/Plan-598337872cf94fdf8782e53db20768a5",
        "https://notion.so/59833787-2cf9-4fdf-8782-e53db20768a5/",
        "https://www.notion.so/00000000000000000000000000000000?v=1&p=598337872cf94fdf8782e53db20768a5",
    ] {
        assert_eq!(named_by(link).unwrap(), Some((Place::Notion, PAGE.into())), "{link}");
    }
    for title in ["598337872cf94fdf8782e53db20768a5", "Plan", "Plan: https://notion.so", "", "ü"] {
        assert_eq!(named_by(title).unwrap(), None, "{title}");
    }
}

#[test]
fn any_other_link_is_refused() {
    for link in [
        "https://evil.example/document/d/1synthetic-File_ID",
        "https://docs.google.com.evil.example/document/d/1synthetic-File_ID",
        "https://docs.google.com@evil.example/document/d/1synthetic-File_ID",
        "https://docs.google.com/document/d/e/2PACX-synthetic/pub",
        "https://docs.google.com/document/d/a%27b%2F..%2Fsynthetic/edit",
        "https://drive.google.com/drive/my-drive",
        "https://evilnotion.site/Plan-598337872cf94fdf8782e53db20768a5",
        "https://club.notion.site.evil.example/Plan-598337872cf94fdf8782e53db20768a5",
        "https://www.notion.so/Plan",
        "https://www.notion.so/üüüüüüüüüüüüüüüüüüüüüüüüüüüüüüüü",
        "https://",
    ] {
        assert_eq!(named_by(link).unwrap_err().kind(), ErrorKind::InvalidInput, "{link}");
    }
}
