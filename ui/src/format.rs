//! How figures and names are written.

pub fn count(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

pub fn joined(parts: &[&str], between: &str) -> String {
    let given: Vec<_> = parts
        .iter()
        .copied()
        .filter(|part| !part.is_empty())
        .collect();
    given.join(between)
}

pub fn speed(bytes_per_second: f64, in_bits: bool) -> String {
    match bytes_per_second {
        speed if speed <= 0.0 => String::new(),
        speed if in_bits => format!("{:.1} Mbps", speed * 8.0 / 1e6),
        speed => format!("{:.2} MB/s", speed / 1e6),
    }
}

/// "1.4 GB", or nothing if the size is not known.
pub fn size(bytes: f64) -> String {
    match bytes {
        bytes if bytes <= 0.0 => String::new(),
        bytes if bytes < 1e9 => format!("{:.0} MB", (bytes / 1e6).max(1.0)),
        bytes => format!("{:.1} GB", bytes / 1e9),
    }
}

pub fn time_left(seconds: f64) -> String {
    let left = seconds.max(0.0) as u64;
    let (hours, minutes, seconds) = (left / 3600, left % 3600 / 60, left % 60);
    match (left, hours) {
        (0, _) => String::new(),
        (_, 0) => format!("{minutes}:{seconds:02} left"),
        _ => format!("{hours}:{minutes:02}:{seconds:02} left"),
    }
}

/// "Episode 2", the name itself for specials such as "SP1", or nothing for placeholders ("...").
pub fn episode(number: &str) -> String {
    let number = number.trim();
    if !number.contains(char::is_alphanumeric) {
        return String::new();
    }
    if number.starts_with(|first: char| first.is_ascii_digit()) {
        return format!("Episode {number}");
    }
    number.to_owned()
}

/// "Episode 2 · Death Games and Demons". Episodes to come have the name of the show as their title,
/// and some titles repeat the number ("Episode 4: A Knight's Duty").
pub fn calendar_line(number: &str, title: &str, show: &str) -> String {
    let title = title.trim();
    let title = if title == show {
        ""
    } else {
        without_number(title)
    };
    joined(&[&episode(number), title], " · ")
}

fn without_number(title: &str) -> &str {
    let is_start = title
        .get(..8)
        .is_some_and(|start| start.eq_ignore_ascii_case("episode "));
    let rest = if is_start {
        title[8..].trim_start()
    } else {
        return title;
    };
    let end = rest.find(|letter: char| !letter.is_ascii_digit() && letter != '.');
    match end {
        Some(0) => title,
        end => {
            let rest = end.map_or("", |end| &rest[end..]).trim_start();
            rest.strip_prefix(':').unwrap_or(rest).trim_start()
        }
    }
}

/// "Sasaki and Peeps · Season 2 · Episode 2 · 23:40". Many seasons are named after the show, which
/// is then not repeated.
pub fn listed_episode(show: &str, season: &str, number: &str, time: &str) -> String {
    let (show, season) = (show.trim(), season.trim());
    let is_named = season.to_lowercase().contains(&show.to_lowercase());
    let show = if is_named { "" } else { show };
    joined(&[show, season, &episode(number), time], " · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn speed_follows_the_setting() {
        assert_eq!(speed(12_500_000.0, false), "12.50 MB/s");
        assert_eq!(speed(12_500_000.0, true), "100.0 Mbps");
        assert_eq!(speed(0.0, true), "");
    }

    #[test]
    fn time_left_has_hours_only_if_needed() {
        assert_eq!(time_left(0.0), "");
        assert_eq!(time_left(65.9), "1:05 left");
        assert_eq!(time_left(3_725.0), "1:02:05 left");
    }

    #[test]
    fn calendar_cards_spell_out_the_number_and_the_name() {
        let line = |number, title| calendar_line(number, title, "Frieren");
        assert_eq!(
            line("2", "Death Games and Demons"),
            "Episode 2 · Death Games and Demons"
        );
        assert_eq!(
            line("4", "Episode 4: A Knight's Duty"),
            "Episode 4 · A Knight's Duty"
        );
        assert_eq!(line("4", "Episode 4"), "Episode 4");
        assert_eq!(line("SP1", "Frieren"), "SP1");
        assert_eq!(line("...", "Frieren"), "");
        assert_eq!(
            line("3", "Episode of Bardock"),
            "Episode 3 · Episode of Bardock"
        );
    }

    #[test]
    fn listed_episodes_name_the_show_and_the_number() {
        let line = |season| listed_episode("Sasaki and Peeps", season, "2", "23:40");
        assert_eq!(
            line("Season 2"),
            "Sasaki and Peeps · Season 2 · Episode 2 · 23:40"
        );
        assert_eq!(
            line("SASAKI AND PEEPS Season 2"),
            "SASAKI AND PEEPS Season 2 · Episode 2 · 23:40"
        );
    }
}
