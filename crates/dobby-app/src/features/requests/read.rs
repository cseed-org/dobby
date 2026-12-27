//! Reading what someone typed. Anything unclear is asked again, never guessed.

use jiff::civil::Date;

/// A million dollars. More is a typing mistake.
const MAX_CENTS: i64 = 100_000_000;

/// `12`, `$12.50` or `1,200.00`, in cents.
pub fn money(text: &str) -> Option<i64> {
    let text = text.trim();
    let text = text.strip_prefix('$').unwrap_or(text).trim_start();
    let (whole, cents) = text.split_once('.').unwrap_or((text, "00"));
    let mut groups = whole.split(',');
    let first = groups.next()?;
    let rest: Vec<_> = groups.collect();
    let is_number = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    // "1,5" could be one and a half.
    let is_grouped = rest.iter().all(|group| group.len() == 3) && first.len() <= 3;
    if !is_number(first) || !rest.iter().all(|group| is_number(group)) {
        return None;
    }
    if !(rest.is_empty() || is_grouped) || cents.len() != 2 || !is_number(cents) {
        return None;
    }
    let dollars: i64 = whole.replace(',', "").parse().ok()?;
    let total = dollars.checked_mul(100)?.checked_add(cents.parse().ok()?)?;
    (total <= MAX_CENTS).then_some(total)
}

/// "$1,234.50".
pub fn dollars(cents: i64) -> String {
    let digits = (cents / 100).to_string();
    let mut whole = String::new();
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            whole.push(',');
        }
        whole.push(digit);
    }
    format!("${whole}.{:02}", cents % 100)
}

const MONTHS: [&str; 12] = [
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];

/// `2027-01-12`, `1/12`, `1/12/2027`, `Jan 12` or `Jan 12, 2027`. Without a year it is the next such
/// day. `None` also for a day that is over.
pub fn day(text: &str, today: Date) -> Option<Date> {
    let text = text.trim().to_lowercase();
    if let Ok(date) = text.parse::<Date>() {
        return (date >= today).then_some(date);
    }
    let parts: Vec<_> =
        text.split([' ', ',', '/']).map(str::trim).filter(|part| !part.is_empty()).collect();
    let (month, date, year) = match parts[..] {
        [month, date] => (month, date, None),
        [month, date, year] => (month, date, Some(year.parse::<i16>().ok()?)),
        _ => return None,
    };
    let month: i8 = match month.parse() {
        Ok(number) => number,
        Err(_) => {
            let is_it = |name: &&str| month.len() >= 3 && name.starts_with(month);
            i8::try_from(MONTHS.iter().position(|name| is_it(name))?).ok()? + 1
        }
    };
    let date: i8 = date.trim_end_matches(char::is_alphabetic).parse().ok()?;
    let on = |year| Date::new(year, month, date).ok().filter(|day| *day >= today);
    match year {
        Some(year) => on(year),
        None => on(today.year()).or_else(|| on(today.year() + 1)),
    }
}

/// "Jan 12, 2027".
pub fn show_day(date: Date) -> String {
    date.strftime("%b %-d, %Y").to_string()
}

/// The type that the bytes have, whatever the file's name says. Only what the dashboard accepts.
pub fn file_type(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [b'%', b'P', b'D', b'F', b'-', ..] => Some("application/pdf"),
        [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, ..] => Some("image/png"),
        [0xFF, 0xD8, 0xFF, ..] => Some("image/jpeg"),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some("image/webp"),
        [_, _, _, _, b'f', b't', b'y', b'p', brand @ ..] => {
            let brands = [&b"heic"[..], b"heix", b"mif1", b"msf1", b"heim", b"heis"];
            brands.iter().any(|known| brand.starts_with(known)).then_some("image/heic")
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
