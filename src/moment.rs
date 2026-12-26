//! Points in time as state files hold them. The C# app wrote some without a time zone, and the
//! first day of year 1 where there was none.

use chrono::{DateTime, Local, NaiveDateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

fn parse(text: &str) -> Option<DateTime<Utc>> {
    let with_zone = DateTime::parse_from_rfc3339(text).map(|time| time.to_utc());
    let without_zone = || {
        let time: NaiveDateTime = text.parse().ok()?;
        let local = time.and_local_timezone(Local).earliest();
        Some(local.map_or_else(|| time.and_utc(), |time| time.to_utc()))
    };
    with_zone.ok().or_else(without_zone)
}

pub fn serialize<S: Serializer>(time: &DateTime<Utc>, out: S) -> Result<S::Ok, S::Error> {
    time.serialize(out)
}

pub fn deserialize<'de, D: Deserializer<'de>>(source: D) -> Result<DateTime<Utc>, D::Error> {
    Ok(option::deserialize(source)?.unwrap_or_default())
}

pub mod option {
    use super::*;

    pub fn serialize<S: Serializer>(
        time: &Option<DateTime<Utc>>,
        out: S,
    ) -> Result<S::Ok, S::Error> {
        time.serialize(out)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        source: D,
    ) -> Result<Option<DateTime<Utc>>, D::Error> {
        let text = Option::<String>::deserialize(source)?;
        Ok(text.as_deref().and_then(parse))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_of_the_csharp_app_are_read() {
        let time = |text| parse(text).map(|time| time.to_rfc3339());
        assert_eq!(
            time("2026-07-02T03:54:33.1909149-04:00").as_deref(),
            Some("2026-07-02T07:54:33.190914900+00:00")
        );
        assert!(parse("0001-01-01T00:00:00").unwrap() < DateTime::UNIX_EPOCH);
        assert_eq!(parse("soon"), None);
    }
}
