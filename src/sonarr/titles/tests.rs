use super::*;
use crate::sonarr::AlternateTitle;

fn series(id: i32, title: &str) -> Series {
    Series {
        id,
        tvdb_id: id,
        title: title.into(),
        ..Series::default()
    }
}

fn with_alternate(id: i32, title: &str, alternate: &str) -> Series {
    Series {
        alternate_titles: vec![AlternateTitle {
            title: alternate.into(),
        }],
        ..series(id, title)
    }
}

fn special(id: i32, title: &str, runtime: i32) -> Episode {
    Episode {
        id,
        title: title.into(),
        runtime,
        ..Episode::default()
    }
}

fn ids(found: Vec<&Series>) -> Vec<i32> {
    found.into_iter().map(|series| series.id).collect()
}

fn agree(provider: &[&str], sonarr: &[&str]) -> bool {
    episodes_agree(provider.iter().copied(), sonarr.iter().copied())
}

#[test]
fn spelling_does_not_matter() {
    assert_eq!(normalize("SPY×FAMILY"), "spyxfamily");
    assert_eq!(normalize("Rozé"), normalize("Roze"));
    let library = [series(1, "Knights & Magic"), series(2, "SPY×FAMILY")];
    let index = TitleIndex::new(&library);
    assert_eq!(index.find("Knights and Magic").unwrap().id, 1);
    assert_eq!(index.find("SPY x FAMILY").unwrap().id, 2);
    assert!(index.find("").is_none());
}

#[test]
fn a_name_that_several_series_share_is_not_found() {
    let library = [series(1, "Knights & Magic"), series(2, "Knights & Magic")];
    assert!(TitleIndex::new(&library).find("Knights & Magic").is_none());

    let library = [series(1, "Witchblade"), series(2, "Witchblade (2006)")];
    let index = TitleIndex::new(&library);
    assert!(index.find("Witchblade").is_none());
    assert_eq!(index.candidates("Witchblade").len(), 2);
    let index = TitleIndex::new(&library[1..]);
    assert_eq!(ids(index.candidates("Witchblade")), [2]);
    assert!(index.candidates("Unrelated series").is_empty());
}

#[test]
fn collections_of_films_belong_to_their_show() {
    let library = [
        series(965, "Puella Magi Madoka Magica"),
        series(433, "Magia Record: Puella Magi Madoka Magica Side Story"),
        series(7, "Attack on Titan"),
    ];
    let index = TitleIndex::new(&library);
    for (title, expected) in [
        ("Puella Magi Madoka Magica Movies", Some(965)),
        ("Attack on Titan OAD", Some(7)),
        ("Attack on Titan - The Movie", Some(7)),
        ("Attack on Titan Movies (2013)", Some(7)),
        ("Puella Magi Madoka Magica", None),
        ("Magia Record Movies", None),
        ("Movies", None),
        ("Attack on Titan (2013)", None),
    ] {
        let found = index.find_collection_parent(title).map(|series| series.id);
        assert_eq!(found, expected, "{title}");
    }
    let library = [
        series(1, "Witchblade"),
        with_alternate(2, "Witchblade (2006)", "Witchblade"),
    ];
    let index = TitleIndex::new(&library);
    assert!(index.find_collection_parent("Witchblade Movies").is_none());
}

#[test]
fn similar_names_only_suggest_a_series() {
    for (title, known) in [
        ("Haganai", "Haganai: I Don't Have Many Friends"),
        (
            "We, Without Wings - under the innocent sky",
            "We Without Wings",
        ),
        ("Sankarea", "Sankarea: Undying Love"),
        ("Witchblade", "Witchblade (2006)"),
        (
            "WorldEnd: What do you do at the end of the world? Are you busy? Will you save us",
            "WorldEnd: What are you doing at the end of the world? Are you busy? Will you save us?",
        ),
        ("Clannad After Story", "Clannad"),
        ("Overlord (Spanish Dub)", "Overlord"),
        ("Gintama Season 2", "Gintama"),
        ("Attack on Titan Final Season", "Attack on Titan"),
        ("Tsukimonogatari", "Monogatari"),
        ("Nekomonogatari Black", "Monogatari"),
    ] {
        let library = [series(7, known)];
        let index = TitleIndex::new(&library);
        assert!(index.find(title).is_none(), "{title}");
        assert_eq!(ids(index.candidates(title)), [7], "{title}");
    }
    let library = [with_alternate(
        7,
        "Senki Zesshou Symphogear",
        "Senki Zesshou Symphogear GX",
    )];
    let index = TitleIndex::new(&library);
    assert!(index.find("Symphogear GX").is_none());
    assert_eq!(ids(index.candidates("Symphogear GX")), [7]);

    let library = [series(1, "Blue"), series(2, "Noragami")];
    let index = TitleIndex::new(&library);
    assert!(index.candidates("Blue Lock").is_empty());
    assert!(index.candidates("Dr. Stone").is_empty());
}

#[test]
fn a_description_suggests_the_shows_that_it_names() {
    let library = [
        series(894, "Deadman Wonderland"),
        series(492, "Monster"),
        with_alternate(66, "Love Live! Nijigasaki", "SPY×FAMILY & Friends"),
        series(580, "Blade (2011)"),
        series(3, "Red"),
    ];
    let index = TitleIndex::new(&library);
    let named = |text| ids(index.candidates_with("The Red Knife Wielder", text));
    assert_eq!(
        named("Before he was an inmate at Deadman Wonderland, Senji met a monster."),
        [894, 492]
    );
    assert_eq!(named("He draws his blade."), [580]);
    assert_eq!(named("Red wonderland, dead man, monsters"), [0; 0]);
}

#[test]
fn a_show_with_a_short_name_is_suggested_for_its_film() {
    let library = [series(55, "BEM"), series(7, "K")];
    let index = TitleIndex::new(&library);
    assert_eq!(ids(index.candidates("BEM: Become Human")), [55]);
    assert_eq!(ids(index.candidates("K: Missing Kings")), [0; 0]);
}

#[test]
fn a_year_marks_an_edition_of_the_same_title() {
    assert!(is_edition_of("Witchblade", &series(1, "Witchblade (2006)")));
    assert!(!is_edition_of("Witchblade", &series(1, "Witchblade")));
    assert!(!is_edition_of(
        "Witchblade",
        &series(1, "Witchblade Zero (2006)")
    ));
}

/// Season 0 as TVDB had it on 13 November 2026.
fn overlord() -> Vec<Episode> {
    let mut episodes = vec![
        special(10, "Movie: The Undead King", 102),
        special(11, "Movie: The Dark Hero", 93),
        special(14, "The Undead King - Theater Manners", 2),
        special(15, "The Dark Hero - Theater Manners", 2),
        special(99, "The Dark Hero", 24),
    ];
    episodes[4].season_number = 1;
    episodes
}

#[test]
fn a_film_is_the_special_and_not_a_clip_named_after_it() {
    let specials = overlord();
    // The running time is not always known. The closer title decides then.
    for minutes in [93, 0] {
        let find = |film| find_film(film, minutes, "Overlord", &specials).unwrap().id;
        assert_eq!(find("Overlord: The Dark Hero"), 11);
        assert_eq!(find("Overlord: The Undead King"), 10);
    }
}

#[test]
fn the_running_time_tells_two_equal_titles_apart() {
    let specials = [
        special(
            3,
            "Heaven's Lost Property Final - The Movie: Eternally My Master",
            50,
        ),
        special(
            4,
            "Heaven’s Lost Property Final: The Movie - Eternally My Master",
            24,
        ),
    ];
    let film = "Heaven's Lost Property Final – The Movie: Eternally My Master";
    let find = |minutes| find_film(film, minutes, "Heaven's Lost Property", &specials);
    assert!(find(0).is_none());
    assert_eq!(find(49).unwrap().id, 3);
}

#[test]
fn films_are_found_although_their_titles_are_translated_differently() {
    let specials = [
        special(
            1,
            "Kabaneri of the Iron Fortress Recap 1: Gathering Light",
            105,
        ),
        special(
            2,
            "Kabaneri of the Iron Fortress Recap 2: Burning Life",
            105,
        ),
        special(3, "Date A Live Movie: Mayuri Judgment", 75),
        special(
            16,
            "Episode of Arabasta: The Desert Princess and the Pirates",
            90,
        ),
        special(17, "Gintama: The Final", 104),
        special(
            7,
            "Gintama: The Movie: The Final Chapter: Be Forever Yorozuya",
            110,
        ),
        special(12, "Psycho-Pass: The Movie", 110),
        special(20, "Psycho-Pass: Providence", 120),
        special(5, "CODE: White", 110),
        special(6, "SPY×FAMILY CODE: White - Movie Etiquette Course", 2),
    ];
    let kabaneri = "Kabaneri of the Iron Fortress";
    for (film, show, expected) in [
        (
            "Kabaneri of the Iron Fortress: Life That Burns",
            kabaneri,
            2,
        ),
        (
            "Kabaneri of the Iron Fortress: Light That Gathers",
            kabaneri,
            1,
        ),
        ("Date A Live The Movie: Mayuri Judgement", "Date A Live", 3),
        (
            "One Piece Film: The Desert Princess and the Pirates, Adventures in Alabasta",
            "One Piece",
            16,
        ),
        ("Gintama: The Very Final", "Gintama", 17),
        ("PSYCHO-PASS: The Movie", "Psycho-Pass", 12),
        ("SPY x FAMILY CODE: White", "SPY x FAMILY", 5),
    ] {
        let found = find_film(film, 0, show, &specials).map(|special| special.id);
        assert_eq!(found, Some(expected), "{film}");
    }
}

#[test]
fn the_language_in_a_title_does_not_make_another_film() {
    let specials = [
        special(1, "Compilation: Air Communication", 123),
        special(2, "Movie I: The King of Eden", 82),
        special(3, "Movie II: Paradise Lost", 92),
    ];
    for (film, expected) in [
        ("King of Eden (English Dub)", 2),
        ("Paradise Lost (Sub)", 3),
    ] {
        let found = find_film(film, 0, "Eden of the East", &specials);
        assert_eq!(found.map(|special| special.id), Some(expected), "{film}");
    }
}

#[test]
fn a_film_that_tvdb_does_not_have_is_not_found() {
    let specials = [
        special(
            1,
            "Monster - A Monster Without A Name by Franz Bonaparta",
            0,
        ),
        special(2, "Assassination Classroom the Movie: 365 Days' Time", 92),
        special(3, "Fairy Tale Revengers - Snow White #3", 4),
    ];
    for (film, show) in [
        ("Monster Strike The Movie", "Monster"),
        (
            "Assassination Classroom the Movie: Our Time",
            "Assassination Classroom",
        ),
        ("Tokyo Revengers (Live-Action Movie)", "Tokyo Revengers"),
    ] {
        assert!(find_film(film, 0, show, &specials).is_none(), "{film}");
    }
}

#[test]
fn two_equal_episode_titles_prove_that_shows_are_the_same() {
    assert!(agree(
        &["A New Friend!", "The Journey"],
        &["A new friend", "The Journey", "Other"]
    ));
    assert!(agree(
        &["Distant Memories", "Haruka's Heart"],
        &[
            "Migiwa Kazuha Arc I: Distant Memories",
            "Migiwa Kazuha Arc IV: Haruka's Heart"
        ]
    ));
    assert!(!agree(
        &["Distant Memories"],
        &[
            "First Arc I: Distant Memories",
            "Second Arc I: Distant Memories"
        ]
    ));
    assert!(!agree(
        &["Episode 1", "Episode 2"],
        &["Episode 1", "Episode 2"]
    ));
    assert!(!agree(
        &["The Beginning", "The Beginning"],
        &["The Beginning"]
    ));
    assert!(!agree(
        &["Orchestra Concert"],
        &["The Beginning", "The Journey"]
    ));
}

#[test]
fn translated_titles_need_an_equal_one_and_support_from_two_others() {
    let provider = [
        "My Favorite Animal is Pegasus",
        "Is the busty cream girl here yet?",
        "Please, Always Be a Fan, Okay?",
    ];
    let sonarr = [
        "The Animal I Like is the Pegasus",
        "No Big-Busted Cream Girl Yet?!",
        "Please, Always Be a Fan, Okay?",
    ];
    assert!(agree(&provider, &sonarr));
    assert!(!agree(&provider[..2], &sonarr));
    assert!(!agree(&[provider[0], provider[0], provider[2]], &sonarr));
}
