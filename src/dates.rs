//! A lenient date parser for the formats found in news pages, in the
//! manner of python-dateutil: ISO 8601, RFC 2822 and free forms such as
//! `December 17, 2013 5:30 PM` or `17/12/2013`.

use std::fmt;
use std::sync::LazyLock;

use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use regex::Regex;
use serde::{Deserialize, Serialize};

/// A publish date: a date and time, with the UTC offset when the source
/// gave one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PublishDate {
    pub datetime: NaiveDateTime,
    pub offset: Option<FixedOffset>,
}

impl PublishDate {
    pub fn naive(datetime: NaiveDateTime) -> Self {
        PublishDate {
            datetime,
            offset: None,
        }
    }

    pub fn date(&self) -> NaiveDate {
        self.datetime.date()
    }

    /// The date with its offset, when known.
    pub fn with_offset(&self) -> Option<DateTime<FixedOffset>> {
        let off = self.offset?;
        self.datetime.and_local_timezone(off).single()
    }

    /// ISO 8601, like Python's `isoformat()`: `2013-11-27T00:00:00` or
    /// `2013-11-27T10:20:00+00:00`.
    pub fn to_iso(&self) -> String {
        let dt = self.datetime;
        let mut s = dt.format("%Y-%m-%dT%H:%M:%S").to_string();
        let micros = dt.nanosecond() / 1000;
        if micros != 0 {
            s.push_str(&format!(".{micros:06}"));
        }
        if let Some(off) = self.offset {
            let secs = off.local_minus_utc();
            let sign = if secs < 0 { '-' } else { '+' };
            let secs = secs.abs();
            s.push_str(&format!(
                "{sign}{:02}:{:02}",
                secs / 3600,
                (secs % 3600) / 60
            ));
        }
        s
    }

    /// Parses a date; see [`parse_date`].
    pub fn parse(s: &str) -> Option<Self> {
        parse_date(s)
    }
}

impl fmt::Display for PublishDate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_iso())
    }
}

impl Serialize for PublishDate {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.to_iso())
    }
}

impl<'de> Deserialize<'de> for PublishDate {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        parse_date(&s).ok_or_else(|| serde::de::Error::custom(format!("bad date {s:?}")))
    }
}

const MONTHS: &[&str] = &[
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const MONTHS_FULL: &[&str] = &[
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
const WEEKDAYS: &[&str] = &[
    "mon",
    "tue",
    "tues",
    "wed",
    "thu",
    "thur",
    "thurs",
    "fri",
    "sat",
    "sun",
    "monday",
    "tuesday",
    "wednesday",
    "thursday",
    "friday",
    "saturday",
    "sunday",
];
const JUMP: &[&str] = &[
    "at", "on", "and", "of", "the", "ad", "t", "st", "nd", "rd", "th",
];
/// Zone names that carry no usable offset here; the date stays naive.
const IGNORED_ZONES: &[&str] = &[
    "est", "edt", "cst", "cdt", "mst", "mdt", "pst", "pdt", "bst", "cet", "cest", "eet", "eest",
    "ist", "jst", "kst", "aest", "aedt", "msk", "hst", "akst", "akdt", "wet", "west",
];

fn month_from_word(w: &str) -> Option<u32> {
    let w = w.trim_end_matches('.');
    if let Some(i) = MONTHS_FULL.iter().position(|m| *m == w) {
        return Some(i as u32 + 1);
    }
    if w == "sept" {
        return Some(9);
    }
    MONTHS.iter().position(|m| *m == w).map(|i| i as u32 + 1)
}

fn offset_from(s: &str) -> Option<FixedOffset> {
    let s = s.trim();
    if matches!(s, "z" | "utc" | "gmt") {
        return FixedOffset::east_opt(0);
    }
    let (sign, rest) = match s.as_bytes().first()? {
        b'+' => (1, &s[1..]),
        b'-' => (-1, &s[1..]),
        _ => return None,
    };
    let digits: String = rest.chars().filter(char::is_ascii_digit).collect();
    let (h, m) = match digits.len() {
        2 => (digits.parse::<i32>().ok()?, 0),
        4 => (
            digits[..2].parse::<i32>().ok()?,
            digits[2..].parse::<i32>().ok()?,
        ),
        _ => return None,
    };
    if h > 23 || m > 59 {
        return None;
    }
    FixedOffset::east_opt(sign * (h * 3600 + m * 60))
}

fn two_digit_year(y: i32) -> i32 {
    // Within 50 years of the current century, like dateutil.
    let now = chrono::Local::now().year();
    let century = now / 100 * 100;
    let mut year = century + y;
    if year >= now + 50 {
        year -= 100;
    } else if year < now - 50 {
        year += 100;
    }
    year
}

static ISO: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(\d{4})-?(\d{2})-?(\d{2})(?:[t\s]+(\d{1,2}):?(\d{2})(?::?(\d{2})(?:[.,](\d+))?)?)?\s*(z|utc|gmt|[+-]\d{2}:?\d{2}|[+-]\d{2})?$",
    )
    .unwrap()
});

static TIME: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:^|[\sT,])(\d{1,2}):(\d{2})(?::(\d{2})(?:[.,](\d+))?)?\s*(a\.?m\.?|p\.?m\.?)?(?:\s*(z|utc|gmt)\b)?(?:\s*([+-]\d{2}:?\d{2}))?",
    )
    .unwrap()
});

static HOUR_AMPM: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(\d{1,2})\s*(a\.?m\.?|p\.?m\.?)(?:\s|$)").unwrap());

static TOKENS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[a-z]+\.?|\d+").unwrap());

fn fraction_to_nanos(frac: &str) -> u32 {
    let mut f: String = frac.chars().take(9).collect();
    while f.len() < 9 {
        f.push('0');
    }
    f.parse().unwrap_or(0)
}

fn build(
    y: i32,
    m: u32,
    d: u32,
    time: (u32, u32, u32, u32),
    offset: Option<FixedOffset>,
) -> Option<PublishDate> {
    let date = NaiveDate::from_ymd_opt(y, m, d)?;
    let t = NaiveTime::from_hms_nano_opt(time.0, time.1, time.2, time.3)?;
    Some(PublishDate {
        datetime: date.and_time(t),
        offset,
    })
}

/// Parses a date in any of the common formats. Returns `None` for text that
/// is not a date or lacks a year and month.
pub fn parse_date(input: &str) -> Option<PublishDate> {
    let s = input.trim();
    if s.is_empty() || s.len() > 100 {
        return None;
    }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) {
        return Some(PublishDate {
            datetime: dt.naive_local(),
            offset: Some(*dt.offset()),
        });
    }
    if let Ok(dt) = DateTime::parse_from_rfc2822(s) {
        return Some(PublishDate {
            datetime: dt.naive_local(),
            offset: Some(*dt.offset()),
        });
    }
    let lower = s.to_lowercase();
    if let Some(c) = ISO.captures(&lower) {
        let num = |i: usize| c.get(i).and_then(|m| m.as_str().parse::<u32>().ok());
        let nanos = c.get(7).map(|m| fraction_to_nanos(m.as_str())).unwrap_or(0);
        let offset = c.get(8).and_then(|m| offset_from(m.as_str()));
        return build(
            c[1].parse().ok()?,
            num(2)?,
            num(3)?,
            (
                num(4).unwrap_or(0),
                num(5).unwrap_or(0),
                num(6).unwrap_or(0),
                nanos,
            ),
            offset,
        );
    }

    // Free form: take out the time, then read the date words and numbers.
    let mut rest = lower.clone();
    let mut time = (0, 0, 0, 0);
    let mut offset = None;
    if let Some(c) = TIME.captures(&lower) {
        let mut h: u32 = c[1].parse().ok()?;
        let mi: u32 = c[2].parse().ok()?;
        let sec: u32 = c.get(3).map_or(Some(0), |m| m.as_str().parse().ok())?;
        let nanos = c.get(4).map(|m| fraction_to_nanos(m.as_str())).unwrap_or(0);
        if let Some(ap) = c.get(5) {
            let pm = ap.as_str().starts_with('p');
            if h == 12 {
                h = 0;
            }
            if pm {
                h += 12;
            }
        }
        time = (h, mi, sec, nanos);
        offset = c
            .get(7)
            .and_then(|m| offset_from(m.as_str()))
            .or_else(|| c.get(6).and_then(|m| offset_from(m.as_str())));
        let m = c.get(0).unwrap();
        rest.replace_range(m.range(), " ");
    } else if let Some(c) = HOUR_AMPM.captures(&lower) {
        let mut h: u32 = c[1].parse().ok()?;
        if h == 12 {
            h = 0;
        }
        if c[2].starts_with('p') {
            h += 12;
        }
        time = (h, 0, 0, 0);
        let m = c.get(0).unwrap();
        rest.replace_range(m.range(), " ");
    }

    let mut month: Option<u32> = None;
    let mut nums: Vec<&str> = Vec::new();
    let mut prev_was_num = false;
    for tok in TOKENS.find_iter(&rest) {
        let t = tok.as_str();
        if t.as_bytes()[0].is_ascii_digit() {
            nums.push(t);
            prev_was_num = true;
            continue;
        }
        let w = t.trim_end_matches('.');
        if let Some(m) = month_from_word(w) {
            if month.is_some() {
                return None;
            }
            month = Some(m);
        } else if WEEKDAYS.contains(&w) || IGNORED_ZONES.contains(&w) {
        } else if matches!(w, "z" | "utc" | "gmt") {
            offset = offset.or(FixedOffset::east_opt(0));
        } else if JUMP.contains(&w) || (prev_was_num && matches!(w, "st" | "nd" | "rd" | "th")) {
        } else {
            return None;
        }
        prev_was_num = false;
    }
    // A trailing "+0100" left behind by the date part.
    static TRAILING_OFFSET: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\s([+-]\d{2}:?\d{2})\s*$").unwrap());
    if offset.is_none()
        && let Some(c) = TRAILING_OFFSET.captures(&rest)
    {
        offset = offset_from(&c[1]);
        let digits: String = c[1].chars().filter(char::is_ascii_digit).collect();
        let head: String = digits.chars().take(2).collect();
        let tail: String = digits.chars().skip(2).collect();
        nums.retain(|n| *n != digits && *n != head && *n != tail);
    }

    let n: Vec<u32> = nums.iter().filter_map(|x| x.parse().ok()).collect();
    let (y, m, d) = if let Some(m) = month {
        match n.as_slice() {
            [a] if nums[0].len() == 4 => (*a as i32, m, 1),
            [a, b] => {
                if nums[0].len() == 4 || *a > 31 {
                    (*a as i32, m, *b)
                } else if nums[1].len() == 4 || *b > 31 {
                    (*b as i32, m, *a)
                } else {
                    (two_digit_year(*b as i32), m, *a)
                }
            }
            [a, b, c] if nums[0].len() == 4 => (*a as i32, m, *b.max(c)),
            _ => return None,
        }
    } else {
        match n.as_slice() {
            [a] if nums[0].len() == 8 => {
                let v = *a;
                ((v / 10000) as i32, (v / 100) % 100, v % 100)
            }
            [a, b] if nums[0].len() == 4 => (*a as i32, *b, 1),
            [a, b, c] => {
                if nums[0].len() == 4 || *a > 31 {
                    (*a as i32, *b, *c)
                } else {
                    let year = if nums[2].len() == 4 {
                        *c as i32
                    } else {
                        two_digit_year(*c as i32)
                    };
                    if *a > 12 {
                        (year, *b, *a)
                    } else {
                        (year, *a, *b)
                    }
                }
            }
            _ => return None,
        }
    };
    build(y, m, d, time, offset)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iso(s: &str) -> Option<String> {
        parse_date(s).map(|d| d.to_iso())
    }

    #[test]
    fn formats() {
        assert_eq!(
            iso("2013-11-27T00:00:00Z").unwrap(),
            "2013-11-27T00:00:00+00:00"
        );
        assert_eq!(iso("2013-11-27").unwrap(), "2013-11-27T00:00:00");
        assert_eq!(iso("2013-11-27 10:20:30").unwrap(), "2013-11-27T10:20:30");
        assert_eq!(
            iso("2016-12-18T19:01:12.123+0100").unwrap(),
            "2016-12-18T19:01:12.123000+01:00"
        );
        assert_eq!(
            iso("Tue, 17 Dec 2013 10:20:00 GMT").unwrap(),
            "2013-12-17T10:20:00+00:00"
        );
        assert_eq!(
            iso("December 17, 2013 5:30 PM").unwrap(),
            "2013-12-17T17:30:00"
        );
        assert_eq!(iso("Dec 17th, 2013").unwrap(), "2013-12-17T00:00:00");
        assert_eq!(iso("17 December 2013").unwrap(), "2013-12-17T00:00:00");
        assert_eq!(iso("2013/12/17/").unwrap(), "2013-12-17T00:00:00");
        assert_eq!(iso("12/10/2013").unwrap(), "2013-12-10T00:00:00");
        assert_eq!(iso("25/10/2013").unwrap(), "2013-10-25T00:00:00");
        assert_eq!(iso("20131217").unwrap(), "2013-12-17T00:00:00");
        assert_eq!(iso("2013-dec-17").unwrap(), "2013-12-17T00:00:00");
        assert_eq!(
            iso("Monday, December 16, 2013 at 11:04 AM EST").unwrap(),
            "2013-12-16T11:04:00"
        );
    }

    #[test]
    fn rejects() {
        assert!(parse_date("").is_none());
        assert!(parse_date("hello world").is_none());
        assert!(parse_date("Published by staff").is_none());
        assert!(parse_date("2013-13-45").is_none());
        assert!(parse_date("10:30").is_none());
    }
}
