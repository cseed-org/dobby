use super::*;
use jiff::civil::date;

const TODAY: Date = date(2026, 12, 26);

fn choice(id: &str, name: &str) -> Choice {
    Choice { id: id.into(), name: name.into() }
}

fn purchase() -> Draft {
    let accounts = vec![choice("a1", "Food"), choice("a2", "Supplies")];
    let events = vec![choice("e1", "Synthetic demo night")];
    Draft::new(Kind::Purchase, accounts, vec![choice("f1", "Operating")], events)
}

fn answer_all(draft: &mut Draft, answers: &[&str]) -> Outcome {
    let (last, earlier) = answers.split_last().unwrap();
    for answer in earlier {
        assert_eq!(draft.answer(answer, TODAY), Outcome::Asks, "{answer}");
    }
    draft.answer(last, TODAY)
}

#[test]
fn a_purchase_is_asked_for_step_by_step() {
    let mut draft = purchase();
    assert!(draft.question().starts_with("**1 of 12.** Who pays?"), "one fund: no question");
    let link = "<https://shop.example/pizza?id=1>";
    let answers = ["2", "Pizza", "Synthetic Pizza", link, "3", "$12.50", "4", "food", "1"];
    assert_eq!(answer_all(&mut draft, &answers), Outcome::Asks);
    assert_eq!(answer_all(&mut draft, &["Jan 9", "Dinner", "DONE"]), Outcome::Complete);
    let new = draft.purchase().unwrap();
    assert_eq!((new.kind, new.quantity), (PurchaseType::ClubPurchase, 3));
    assert_eq!((new.unit_cost_cents, new.tax_ship_cents), (1250, 400));
    assert_eq!((&*new.expense_account_id, &*new.fund_id), ("a1", "f1"));
    assert_eq!(new.event_id.as_deref(), Some("e1"));
    assert_eq!(new.item_url.as_deref(), Some("https://shop.example/pizza?id=1"));
    assert_eq!(new.needed_by, Some(date(2027, 1, 9)));
    assert_eq!(check_purchase(&new, TODAY), Ok(()));
}

#[test]
fn a_design_is_asked_for_step_by_step() {
    let mut draft = Draft::new(Kind::Design, vec![], vec![], vec![]);
    let answers = ["1", "Poster", "Big letters", "skip", "skip"];
    assert_eq!(answer_all(&mut draft, &answers), Outcome::Asks);
    assert_eq!(draft.design(), None, "one answer is missing");
    assert_eq!(draft.answer("high", TODAY), Outcome::Complete);
    let new = draft.design().unwrap();
    assert_eq!((new.kind, new.urgency), (DesignType::Poster, Urgency::High));
    assert_eq!((new.formats.clone(), new.due_date, new.event_id.clone()), (None, None, None));
    assert_eq!(check_design(&new, TODAY), Ok(()));
}

#[test]
fn what_does_not_fit_is_asked_again() {
    let mut draft = purchase();
    let long = "é".repeat(201);
    let wrong: [(&str, &[&str]); 12] = [
        ("1", &["", "3", "me", "skip"]),
        ("Pizza", &["", &long, "skip"]),
        ("Shop", &["skip"]),
        ("skip", &["pizza", "javascript:alert(1)", "file:///etc", "https://me:pw@shop.example"]),
        ("1", &["0", "-1", "10001", "two"]),
        ("5", &["1,5", "five"]),
        ("skip", &["5%"]),
        ("2", &["0", "3", "Foo"]),
        ("skip", &["2", "another"]),
        ("skip", &["yesterday", "2020-01-01"]),
        ("Dinner", &[""]),
        ("done", &["ok", "skip"]),
    ];
    for (right, wrong) in wrong {
        let step = draft.step;
        for answer in wrong {
            let outcome = draft.answer(answer, TODAY);
            assert!(matches!(outcome, Outcome::Again(_)), "{step:?}: {answer}");
            assert_eq!(draft.step, step);
        }
        draft.answer(right, TODAY);
    }
    assert!(draft.purchase().is_some());
}

#[test]
fn people_can_go_back_and_leave() {
    let mut draft = purchase();
    assert!(matches!(draft.answer("back", TODAY), Outcome::Again(_)));
    draft.answer("1", TODAY);
    draft.answer("Pizza", TODAY);
    assert_eq!(draft.answer("Back", TODAY), Outcome::Asks);
    assert_eq!(draft.step, Step::Title);
    draft.answer("Pasta", TODAY);
    assert_eq!(draft.answer(" CANCEL ", TODAY), Outcome::Cancelled);
    assert!(!format!("{draft:?}").contains("Pasta"));
}

#[test]
fn an_edited_request_keeps_the_same_rules() {
    let mut draft = purchase();
    let answers = ["1", "Pizza", "Shop", "skip", "1", "5", "skip", "1", "skip", "skip", "Dinner"];
    answer_all(&mut draft, &answers);
    let good = draft.purchase().unwrap();
    let wrong = [
        NewPurchase { title: " ".into(), ..good.clone() },
        NewPurchase { quantity: 0, ..good.clone() },
        NewPurchase { unit_cost_cents: -1, ..good.clone() },
        NewPurchase { tax_ship_cents: i64::MAX, ..good.clone() },
        NewPurchase { needed_by: Some(date(2026, 12, 25)), ..good.clone() },
        NewPurchase { item_url: Some("ftp://a.example".into()), ..good.clone() },
    ];
    for new in wrong {
        assert!(check_purchase(&new, TODAY).is_err());
    }
}
