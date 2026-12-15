//! The time in words, for the Spoken clock face (docs/DECK-REDESIGN-AGENT.md §2.5).

/// The three lines of the Spoken face, in upper case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpokenTime {
    /// "TEN"
    pub hour: String,
    /// "FORTY-TWO", "OH FIVE" or "O’CLOCK"
    pub minute: String,
    /// "AND EIGHTEEN SECONDS"
    pub second: String,
}

const ONES: [&str; 20] = [
    "ZERO",
    "ONE",
    "TWO",
    "THREE",
    "FOUR",
    "FIVE",
    "SIX",
    "SEVEN",
    "EIGHT",
    "NINE",
    "TEN",
    "ELEVEN",
    "TWELVE",
    "THIRTEEN",
    "FOURTEEN",
    "FIFTEEN",
    "SIXTEEN",
    "SEVENTEEN",
    "EIGHTEEN",
    "NINETEEN",
];
const TENS: [&str; 6] = ["", "", "TWENTY", "THIRTY", "FORTY", "FIFTY"];

/// 0-59 in words: "SEVEN", "SEVENTEEN", "TWENTY", "TWENTY-SEVEN".
fn number(n: u32) -> String {
    let n = n % 60;
    if n < 20 {
        ONES[n as usize].to_string()
    } else if n.is_multiple_of(10) {
        TENS[(n / 10) as usize].to_string()
    } else {
        format!("{}-{}", TENS[(n / 10) as usize], ONES[(n % 10) as usize])
    }
}

/// The time in words. `hour` is 0-23 and is shown on a 12-hour clock.
pub fn spoken_time(hour: u32, minute: u32, second: u32) -> SpokenTime {
    let h12 = match hour % 12 {
        0 => 12,
        h => h,
    };
    let minute = match minute % 60 {
        0 => "O’CLOCK".to_string(),
        m @ 1..=9 => format!("OH {}", number(m)),
        m => number(m),
    };
    let second = match second % 60 {
        1 => "AND ONE SECOND".to_string(),
        s => format!("AND {} SECONDS", number(s)),
    };
    SpokenTime {
        hour: number(h12),
        minute,
        second,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(h: u32, m: u32, s: u32, hour: &str, minute: &str, second: &str) {
        let t = spoken_time(h, m, s);
        assert_eq!(
            (t.hour.as_str(), t.minute.as_str(), t.second.as_str()),
            (hour, minute, second)
        );
    }

    #[test]
    fn spec_examples() {
        check(10, 42, 18, "TEN", "FORTY-TWO", "AND EIGHTEEN SECONDS");
        check(12, 0, 0, "TWELVE", "O’CLOCK", "AND ZERO SECONDS");
        check(9, 5, 1, "NINE", "OH FIVE", "AND ONE SECOND");
        check(15, 20, 40, "THREE", "TWENTY", "AND FORTY SECONDS");
    }

    #[test]
    fn midnight_and_teens() {
        check(0, 13, 59, "TWELVE", "THIRTEEN", "AND FIFTY-NINE SECONDS");
        check(23, 27, 2, "ELEVEN", "TWENTY-SEVEN", "AND TWO SECONDS");
    }

    #[test]
    fn hour_and_minute_fit_twelve_characters() {
        for h in 0..24 {
            for m in 0..60 {
                let t = spoken_time(h, m, 0);
                assert!(t.hour.chars().count() <= 12, "{h}:{m} hour {}", t.hour);
                assert!(
                    t.minute.chars().count() <= 12,
                    "{h}:{m} minute {}",
                    t.minute
                );
            }
        }
    }
}
