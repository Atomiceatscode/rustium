use super::*;

fn date(year: i32, month: u8, day: u8) -> Date {
    Date { year, month, day }
}

#[test]
fn calendars_agree_with_known_dates() {
    for (cal, y, m, d, iso) in [
        (Cal::Persian, 1403, 1, 1, date(2024, 3, 20)),
        (Cal::Persian, 1404, 1, 1, date(2025, 3, 21)),
        (Cal::Hebrew, 5784, 1, 1, date(2023, 9, 16)),
        (Cal::Hebrew, 5785, 1, 1, date(2024, 10, 3)),
        (Cal::Chinese, 2024, 1, 1, date(2024, 2, 10)),
        (Cal::Chinese, 2025, 1, 1, date(2025, 1, 29)),
        (Cal::Dangi, 2024, 1, 1, date(2024, 2, 10)),
        (Cal::Coptic, 1741, 1, 1, date(2024, 9, 11)),
        (Cal::Ethiopic, 2017, 1, 1, date(2024, 9, 11)),
        (Cal::Indian, 1946, 1, 1, date(2024, 3, 21)),
        (Cal::Buddhist, 2567, 2, 29, date(2024, 2, 29)),
        (Cal::UmmAlQura, 1445, 9, 1, date(2024, 3, 11)),
        (Cal::Civil, 1445, 1, 1, date(2023, 7, 19)),
        (Cal::Tabular, 1445, 1, 1, date(2023, 7, 18)),
    ] {
        assert_eq!(cal.date(y, m, d), iso, "{} {y}-{m}-{d}", cal.id());
        let f = cal.fields(iso);
        assert_eq!((f.year, f.month, f.day), (y, m, d), "{} {}", cal.id(), iso.text());
    }
}

#[test]
fn every_day_has_one_date_in_each_calendar() {
    for (cal, name) in CALENDARS {
        for n in (-40_000..40_000).step_by(17) {
            let d = Date::from_days(n);
            let f = cal.fields(d);
            assert_eq!(cal.date(f.year, f.month, f.day), d, "{name}");
            assert_eq!(cal.month_of(f.year, f.code), Some(f.month), "{name} {}", d.text());
        }
    }
}
