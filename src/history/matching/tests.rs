//! Most of these shows are real ones that were matched wrongly at some time.

use super::*;

/// An episode of Crunchyroll with its number and title.
fn source(label: &str, title: &str) -> Episode {
    Episode {
        id: format!("{label} {title}"),
        label: label.into(),
        title: title.into(),
        ..Episode::default()
    }
}

fn described(label: &str, title: &str, description: &str) -> Episode {
    Episode {
        description: description.into(),
        ..source(label, title)
    }
}

fn season(number: &str, title: &str, episodes: Vec<Episode>) -> Season {
    let episodes = episodes.into_iter().map(|episode| Episode {
        season_number: number.into(),
        ..episode
    });
    Season {
        id: format!("{number} {title}"),
        number: number.into(),
        title: title.into(),
        episodes: episodes.collect(),
        ..Season::default()
    }
}

/// A season whose episodes are numbered from 1.
fn numbered(number: &str, title: &str, titles: &[&str]) -> Season {
    let episodes = titles.iter().zip(1..);
    let episodes = episodes.map(|(title, number)| source(&number.to_string(), title));
    season(number, title, episodes.collect())
}

fn show(seasons: Vec<Season>) -> Series {
    Series {
        seasons,
        ..Series::default()
    }
}

fn target(id: i32, season_number: i32, episode_number: i32, title: &str) -> sonarr::Episode {
    sonarr::Episode {
        id,
        season_number,
        episode_number,
        title: title.into(),
        ..sonarr::Episode::default()
    }
}

/// The ids 101, 102 and so on for season 1.
fn first_season(titles: &[&str]) -> Vec<sonarr::Episode> {
    let titles = titles.iter().zip(1..);
    titles
        .map(|(title, n)| target(100 + n, 1, n, title))
        .collect()
}

fn ids(show: &Series) -> Vec<Option<i32>> {
    show.episodes().map(|episode| episode.sonarr_id).collect()
}

/// Matches everything anew.
fn matched(seasons: Vec<Season>, targets: &[sonarr::Episode]) -> Vec<Option<i32>> {
    let mut show = show(seasons);
    match_episodes(&mut show, targets, "", true);
    ids(&show)
}

fn all(ids: &[i32]) -> Vec<Option<i32>> {
    ids.iter().copied().map(Some).collect()
}

#[test]
fn season_titles_that_name_specials() {
    for (title, expected) in [
        ("Specials", true),
        ("Show: Specials", true),
        ("Show - Special 2", true),
        ("Special", true),
        ("Season 0", true),
        ("Special Edition HD", false),
        ("A Returner's Magic Should Be Special", false),
        ("The Last Summoner: Season 1", false),
        ("Shuffle!", false),
    ] {
        assert_eq!(is_special_season_title(title), expected, "{title}");
    }
}

#[test]
fn a_season_without_a_number_or_with_a_word_in_its_title_is_no_special() {
    for (title, number) in [
        ("Shuffle!", "0"),
        ("The Last Summoner: Season 1", "0"),
        ("A Returner's Magic Should Be Special", "1"),
    ] {
        let mut season = numbered(number, title, &["To You, in 2000 Years"]);
        season.is_special = true;
        let targets = first_season(&["To You, in 2000 Years"]);
        assert_eq!(matched(vec![season], &targets), all(&[101]), "{title}");
    }
}

#[test]
fn a_link_takes_over_what_sonarr_knows() {
    let mut show = show(vec![numbered("1", "Show", &["To You, in 2000 Years"])]);
    let targets = [sonarr::Episode {
        has_file: true,
        monitored: true,
        absolute_episode_number: Some(1),
        ..target(1001, 1, 1, "To You, in 2000 Years")
    }];
    match_episodes(&mut show, &targets, "", false);
    let episode = show.episodes().next().unwrap();
    assert_eq!(episode.sonarr_label().as_deref(), Some("S01E01"));
    assert_eq!(episode.sonarr_absolute_number, Some(1));
    assert!(episode.sonarr_has_file && episode.sonarr_is_monitored);

    match_episodes(&mut show, &[target(5, 1, 7, "Other")], "", true);
    let episode = show.episodes().next().unwrap();
    assert_eq!(episode.sonarr_label(), None);
    assert!(!episode.sonarr_has_file && !episode.sonarr_is_monitored);
}

#[test]
fn two_editions_share_an_episode() {
    let title = "To You, in 2000 Years";
    let seasons = vec![
        numbered("1", "Show", &[title]),
        numbered("1", "Uncut", &[title]),
    ];
    assert_eq!(matched(seasons, &first_season(&[title])), all(&[101, 101]));
}

#[test]
fn another_edition_takes_over_a_match_only_with_the_same_title() {
    let targets = first_season(&["The Arrival", "The Journey", "Summer Vacation"]);
    for (title, expected) in [
        ("A Day at the Beach", Some(103)),
        ("An Unrelated Story", None),
    ] {
        let titles = ["The Arrival", "The Journey", "A Day at the Beach"];
        let seasons = vec![
            numbered("1", "Show", &titles),
            season("0", "Special Edition HD", vec![source("3", title)]),
        ];
        let expected = [Some(101), Some(102), Some(103), expected];
        assert_eq!(matched(seasons, &targets), expected, "{title}");
    }
}

#[test]
fn a_number_counts_once_two_other_episodes_agree_with_it() {
    let titles = [
        "Red Green Blue Yellow",
        "Bronze Silver Golden Road",
        "Completely Translated Finale",
    ];
    let mut targets = first_season(&[
        "Red Green Blue Orange",
        "Bronze Silver Golden Castle",
        "Summer Vacation",
    ]);
    let seasons = || vec![numbered("1", "Show", &titles)];
    assert_eq!(matched(seasons(), &targets), all(&[101, 102, 103]));

    (targets[0].episode_number, targets[1].episode_number) = (2, 1);
    assert_eq!(matched(seasons(), &targets), [None, None, None]);
}

#[test]
fn numbers_keep_a_similar_title_from_taking_the_wrong_episode() {
    let titles = [
        "A New Arrival",
        "A Quiet Dinner",
        "The Battle Begins",
        "The Battle Begin",
    ];
    let targets = first_season(&[titles[0], titles[1], titles[2], "Uniforms are Uniforms"]);
    let mut show = show(vec![numbered("1", "Show", &titles)]);
    match_episodes(&mut show, &targets, "", true);
    assert_eq!(ids(&show), all(&[101, 102, 103, 104]));

    // The same if the first three were matched earlier.
    show.seasons[0].episodes[3].unlink();
    match_episodes(&mut show, &targets, "", false);
    assert_eq!(ids(&show), all(&[101, 102, 103, 104]));
}

#[test]
fn a_recap_does_not_take_the_place_of_an_episode() {
    let titles = [
        "A New Arrival",
        "A Quiet Dinner",
        "The Battle Begins",
        "The Final Journey",
    ];
    let mut targets = first_season(&titles);
    targets.push(target(200, 0, 1, "The Story So Far"));
    targets.push(target(105, 1, 5, "An Unrelated Episode"));
    for number in ["4", "5"] {
        let mut season = numbered("1", "Show", &titles);
        let recap = Episode {
            season_number: "1".into(),
            ..source(number, "The Story So Far")
        };
        season.episodes.insert(0, recap);
        let expected = all(&[200, 101, 102, 103, 104]);
        assert_eq!(matched(vec![season], &targets), expected, "{number}");
    }
}

#[test]
fn a_number_alone_is_enough_only_if_nothing_else_is_known() {
    let targets = [sonarr::Episode {
        absolute_episode_number: Some(1),
        ..target(1001, 1, 1, "To You, in 2000 Years")
    }];
    for (title, expected) in [("Completely Different Title", None), ("", Some(1001))] {
        for known in [None, Some(1001)] {
            let mut show = show(vec![numbered("1", "", &[title])]);
            show.seasons[0].episodes[0].sonarr_id = known;
            match_episodes(&mut show, &targets, "", false);
            assert_eq!(ids(&show), [expected], "{title} {known:?}");
        }
    }
}

#[test]
fn shows_that_are_numbered_through_match_by_the_absolute_number() {
    let titles = ["Red Green Blue", "Bronze Silver Gold", "Not Translated"];
    let episodes = titles.iter().zip(26..);
    let episodes = episodes.map(|(title, number)| source(&number.to_string(), title));
    let seasons = vec![season("9", "Show", episodes.collect())];
    let targets = ["Red Green Blue", "Bronze Silver Gold", "Another Name"];
    let mut targets = first_season(&targets);
    for (target, number) in targets.iter_mut().zip(26..) {
        target.absolute_episode_number = Some(number);
    }
    assert_eq!(matched(seasons, &targets), all(&[101, 102, 103]));
}

#[test]
fn a_special_is_never_a_regular_episode() {
    let special = |known| Episode {
        is_special: true,
        sonarr_id: known,
        ..source("5.5", "The Bonus Adventure")
    };
    let mut targets = vec![target(1005, 1, 5, "The Bonus Adventure")];
    let seasons = |known| show(vec![season("1", "Show", vec![special(known)])]);
    let mut stale = seasons(Some(1005));
    match_episodes(&mut stale, &targets, "", false);
    assert_eq!(ids(&stale), [None]);

    targets.push(target(2007, 0, 7, "The Bonus Adventure"));
    let mut found = seasons(None);
    match_episodes(&mut found, &targets, "", false);
    let episode = found.episodes().next().unwrap();
    assert_eq!(episode.sonarr_label().as_deref(), Some("S00E07"));

    let pilot = [sonarr::Episode {
        absolute_episode_number: Some(1),
        ..target(1001, 1, 1, "Unrelated Pilot")
    }];
    let ova = vec![numbered("4", "Specials", &["Brand New OVA"])];
    assert_eq!(matched(ova, &pilot), [None]);
}

#[test]
fn an_old_match_by_number_gives_way_to_a_better_one() {
    let mut show = show(vec![season(
        "1",
        "Show",
        vec![Episode {
            sonarr_id: Some(1025),
            ..source("25", "The Inserted Chronicle")
        }],
    )]);
    let targets = [
        target(1025, 1, 25, "The Next Regular Chapter"),
        target(2008, 0, 8, "The Inserted Chronicle"),
    ];
    match_episodes(&mut show, &targets, "", false);
    assert_eq!(ids(&show), all(&[2008]));
    // TVDB knows that it is a special, although Crunchyroll gives it a plain number.
    assert!(show.episodes().next().unwrap().is_special);
}

fn overview(target: sonarr::Episode, overview: &str) -> sonarr::Episode {
    sonarr::Episode {
        overview: overview.into(),
        ..target
    }
}

#[test]
fn a_special_that_crunchyroll_counts_as_an_episode_is_found_by_its_description() {
    let story = "A look back at Season 1 and a short preview of what's to come!";
    let title = "Wistoria: Wand and Sword Special Episode";
    let seasons = vec![season("2", "", vec![described("1", title, story)])];
    let targets = [
        overview(
            target(2101, 2, 1, "The Boy with No Talent"),
            "Will begins his second season at the academy.",
        ),
        overview(
            target(
                2002,
                0,
                2,
                "Season 2 Broadcast Commemorative Special Compilation Episode",
            ),
            story,
        ),
    ];
    assert_eq!(matched(seasons, &targets), all(&[2002]));
}

#[test]
fn translated_specials_are_matched_in_their_order() {
    let seasons = vec![season(
        "4",
        "Specials",
        vec![
            described(
                "1",
                "No Coincidences in This Summer Break (Part 1)",
                "Futaro decides to take the summer off from tutoring. Nino acts extra cold to him \
                 for some reason.",
            ),
            described(
                "2",
                "No Coincidences in This Summer Break (Part 2)",
                "Futaro invites the sisters to the pool. Nino and Miku try to get closer to him.",
            ),
            described(
                "3",
                "Operation Quintuplets (Part 1)",
                "Futaro and the sisters head to Hawaii.",
            ),
            described(
                "4",
                "Operation Quintuplets (Part 2)",
                "The quintuplets help prepare for a date in Hawaii.",
            ),
        ],
    )];
    let targets = [
        overview(
            target(2001, 0, 1, "Movie"),
            "The feature film concludes the school festival story.",
        ),
        overview(
            target(2002, 0, 2, "五等分の花嫁∽ 偶然のない夏休み 前編"),
            "Fuutarou takes a break from tutoring during summer vacation to focus on entrance \
             exams.",
        ),
        overview(
            target(2003, 0, 3, "五等分の花嫁∽ 偶然のない夏休み 後編"),
            "The quintuplets are invited to the swimming pool by Fuutarou. Nino and Miku try to \
             get close to him.",
        ),
        overview(
            target(2004, 0, 4, "五等分の花嫁* Part 1"),
            "Futaro and the quintuplets plan a Hawaii trip.",
        ),
        overview(
            target(2005, 0, 5, "五等分の花嫁* Part 2"),
            "The quintuplets continue their Hawaii trip.",
        ),
    ];
    let expected = all(&[2002, 2003, 2004, 2005]);
    assert_eq!(matched(seasons, &targets), expected);
}

#[test]
fn recaps_between_the_episodes_are_matched_in_their_order() {
    let special = |label: &str, story: &str| Episode {
        is_special: true,
        ..described(label, &format!("Episode {label}"), story)
    };
    let seasons = vec![season(
        "1",
        "Season 1",
        vec![
            special("24.5", "alpha beta gamma delta"),
            special("48.5", "red blue green yellow"),
        ],
    )];
    let targets = [
        overview(target(2001, 0, 1, "Movie"), "unrelated feature film"),
        overview(target(2002, 0, 2, "Episode 7"), "alpha beta epsilon zeta"),
        overview(target(2003, 0, 3, "Episode 13"), "red blue orange purple"),
    ];
    assert_eq!(matched(seasons, &targets), all(&[2002, 2003]));
}

#[test]
fn a_collection_of_films_is_matched_as_a_whole() {
    let film = |number: &str, name: &str, title: &str, story: &str| {
        season(number, name, vec![described("1", title, story)])
    };
    let seasons = vec![
        film(
            "1",
            "Beginnings",
            "Puella Magi Madoka Magica the Movie Pt. 1: Beginnings",
            "A strange creature offers Madoka, a 14-year-old girl, and her friend Sayaka a chance \
             to have any wish granted in exchange for becoming magical girls.",
        ),
        film(
            "2",
            "Eternal",
            "Puella Magi Madoka Magica the Movie Pt. 2: Eternal",
            "Madoka learns from Kyubey that his species makes contracts with magical girls to \
             collect the energy of their despair.",
        ),
        film(
            "3",
            "Rebellion",
            "Puella Magi Madoka Magica the Movie -Rebellion-",
            "Madoka and the other magical girls reappear at Mitakihara fighting nightmares, but \
             Homura senses something is wrong with their world.",
        ),
    ];
    let targets = [
        overview(
            target(1, 1, 1, "As If I Met Her in a Dream..."),
            "Madoka dreams of a girl fighting a monster.",
        ),
        overview(
            target(2, 1, 2, "That Would Be Truly Wonderful"),
            "Kyubey explains the contract to Madoka and Sayaka.",
        ),
        overview(
            target(3, 1, 3, "I'm Not Afraid of Anything Anymore"),
            "Mami fights a witch.",
        ),
        overview(
            target(
                31333,
                0,
                1,
                "Madoka Magica the Movie Part I: The Beginning Story",
            ),
            "Madoka Kaname is a 14-year-old girl offered a wish by a strange creature in exchange \
             for becoming a magical girl.",
        ),
        overview(
            target(
                31334,
                0,
                2,
                "Madoka Magica the Movie Part II: The Eternal Story",
            ),
            "The truth about Kyubey's contracts and the magical girls' despair comes to light.",
        ),
        overview(
            target(
                31335,
                0,
                3,
                "Madoka Magica the Movie Part III: The Rebellion Story",
            ),
            "Homura realizes the world where the magical girls fight nightmares is not what it \
             seems.",
        ),
        target(
            31336,
            0,
            4,
            "Madoka Magica the Movie Part IV: Walpurgisnacht: Rising",
        ),
    ];
    let expected = all(&[31333, 31334, 31335]);
    assert_eq!(matched(seasons, &targets), expected);
}

#[test]
fn unrelated_specials_of_a_long_show_are_not_a_collection() {
    let titles = ["To You, in 2000 Years", "Second Episode"];
    let seasons = vec![
        numbered("1", "", &titles),
        numbered("0", "One Piece HEROINES Special", &["One Piece Heroines"]),
        numbered(
            "3",
            "One Piece: Episode of East Blue",
            &["One Piece: Episode of East Blue"],
        ),
    ];
    let targets = [
        target(1140, 0, 31, "One Piece Recap"),
        target(1144, 0, 35, "One Piece Film: Gold Episode 0"),
    ];
    assert_eq!(matched(seasons, &targets), [None, None, None, None]);
}

#[test]
fn every_dub_of_a_film_is_the_special_of_its_show() {
    let film = "Overlord: The Dark Hero";
    let dub = |id: &str| {
        let mut season = numbered("0", film, &[film]);
        season.id = id.into();
        season.episodes[0].duration_ms = 93 * 60_000;
        season
    };
    let mut show = show(vec![dub("ja"), dub("en")]);
    assert!(is_film(&show));
    let long = |target: sonarr::Episode, runtime| sonarr::Episode { runtime, ..target };
    let targets = [
        long(target(1, 1, 1, "End and Beginning"), 24),
        long(target(11, 0, 11, "Movie: The Dark Hero"), 93),
        long(target(15, 0, 15, "The Dark Hero - Theater Manners"), 2),
    ];
    match_episodes(&mut show, &targets, "Overlord", false);
    assert_eq!(ids(&show), all(&[11, 11]));
}

#[test]
fn seasons_that_tvdb_has_as_specials_are_found_there() {
    let mut pasta = numbered(
        "3",
        "Operation Desert Pasta",
        &["Saga of Tanya the Evil: Operation Desert Pasta"],
    );
    // Different descriptions must not count against a title that is part of the other.
    pasta.episodes[0].description = "Tanya's battalion is sent to the southern continent.".into();
    let seasons = vec![
        numbered(
            "1",
            "PSYCHO-PASS",
            &[
                "Crime Coefficient",
                "Those Capable",
                "Nobody Knows Your Mask",
            ],
        ),
        numbered(
            "4",
            "PSYCHO-PASS: Sinners of the System",
            &[
                "Crime and Punishment",
                "First Guardian",
                "On the Other Side of Love and Hate",
            ],
        ),
        numbered(
            "6",
            "PSYCHO-PASS 3: First Inspector",
            &[
                "Act One (Ziggurat Capture Part 1)",
                "Act Two (Ziggurat Capture Part 2)",
            ],
        ),
        pasta,
        numbered("5", "Something Else", &["A Completely Different Story"]),
    ];
    let mut targets = first_season(&[
        "Crime Coefficient",
        "Those Capable",
        "Nobody Knows Your Mask",
    ]);
    targets.extend([
        target(201, 0, 1, "Criminal Coefficient / Those Capable (Extended)"),
        target(212, 0, 12, "Psycho-Pass: The Movie"),
        target(
            213,
            0,
            13,
            "Psycho-Pass: Sinners of the System - Case.1 Crime and Punishment",
        ),
        target(
            214,
            0,
            14,
            "Psycho-Pass: Sinners of the System - Case.2 First Guardian",
        ),
        target(
            215,
            0,
            15,
            "Sinners of the System: Case.3 - On the Other Side of Love and Hate",
        ),
        target(216, 0, 16, "First Inspector: Ziggurat Capture (Part 1)"),
        target(217, 0, 17, "First Inspector: Ziggurat Capture (Part 2)"),
        overview(
            target(218, 0, 18, "Operation Desert Pasta"),
            "The Imperial Army opens a front in the desert against the Republic.",
        ),
    ]);
    let mut expected = all(&[101, 102, 103, 213, 214, 215, 216, 217, 218]);
    expected.push(None);
    assert_eq!(matched(seasons, &targets), expected);
}

#[test]
fn a_strong_title_counts_more_than_numbers_that_a_recap_has_moved() {
    let before = [
        "Like Majesty",
        "Like an Epoch",
        "Like a Storm",
        "Like a Banner",
        "Like a Gale",
        "Like a Crown",
    ];
    let titles = [
        &before[..],
        &[
            "Like an Embrace",
            "Like Flight",
            "Like a Lion",
            "Like a Royal Road",
        ],
    ]
    .concat();
    let in_sonarr = [
        &before[..],
        &["Like Flights...", "Like a Lion...", "Like a Royal Road..."],
    ]
    .concat();
    let mut targets = first_season(&in_sonarr);
    targets.push(target(201, 0, 1, "Like an Embrace..."));
    assert_eq!(
        matched(vec![numbered("1", "Glass Fleet", &titles)], &targets),
        all(&[101, 102, 103, 104, 105, 106, 201, 107, 108, 109])
    );
}

#[test]
fn a_short_title_matches_one_that_explains_it() {
    let seasons = vec![season("5", "", vec![source("7", "HLB")])];
    let targets = [target(213, 0, 13, "HLB - Hero League of Baseball")];
    assert_eq!(matched(seasons, &targets), all(&[213]));
}

#[test]
fn an_order_is_kept_and_the_sum_is_the_highest() {
    let scores = [vec![0.9, 0.8, 0.0], vec![1.0, 0.1, 0.2]];
    assert_eq!(best_in_order(&scores), [0, 2]);
    assert_eq!(best_in_order(&[vec![0.5, 0.5, 0.6]]), [2]);
}

fn in_sonarr(id: i32, season: i32, number: i32, title: &str) -> sonarr::Episode {
    sonarr::Episode {
        id,
        season_number: season,
        episode_number: number,
        title: title.into(),
        ..sonarr::Episode::default()
    }
}

fn on_crunchyroll(title: &str, season: i32, number: i32, label: &str) -> catalog::Episode {
    catalog::Episode {
        id: "E1".into(),
        title: title.into(),
        series_title: "Example".into(),
        season_id: Some("S1".into()),
        season_title: Some(format!("Season {season}")),
        season_number: season,
        episode_number: number,
        episode: Some(label.into()),
        ..catalog::Episode::default()
    }
}

fn guess(episode: &catalog::Episode, targets: &[sonarr::Episode]) -> Option<i32> {
    guess_episode(episode, targets).map(|found| found.id)
}

#[test]
fn a_special_is_not_taken_for_a_regular_episode_with_its_number() {
    let ova = catalog::Episode {
        season_title: Some("Specials".into()),
        ..on_crunchyroll("Brand New OVA", 4, 1, "1")
    };
    let mut pilot = in_sonarr(1001, 1, 1, "Unrelated Pilot");
    pilot.absolute_episode_number = Some(1);
    assert_eq!(guess(&ova, &[pilot]), None);
}

#[test]
fn a_title_or_a_description_says_more_than_a_number() {
    let digression = on_crunchyroll("Digression: Hinata Sakaguchi", 2, 24, "24.9");
    let targets = [
        in_sonarr(2024, 2, 24, "Octagram"),
        in_sonarr(2007, 0, 7, "Digression - Hinata Sakaguchi"),
    ];
    assert_eq!(guess(&digression, &targets), Some(2007));

    let overview = "A look back at Season 1 and a short preview of what's to come!";
    let special = catalog::Episode {
        description: Some(overview.into()),
        ..on_crunchyroll("Wistoria: Wand and Sword Special Episode", 2, 1, "SP")
    };
    let title = "Season 2 Broadcast Commemorative Special Compilation Episode";
    let mut same = in_sonarr(2002, 0, 2, title);
    same.overview = overview.into();
    let targets = [in_sonarr(2101, 2, 1, "The Boy with No Talent"), same];
    assert_eq!(guess(&special, &targets), Some(2002));
}

#[test]
fn a_number_that_counts_through_all_seasons_is_understood() {
    let plan = on_crunchyroll("The Purification Plan", 3, 278, "278");
    let mut same = in_sonarr(4278, 8, 5, "Purification Strategy");
    same.absolute_episode_number = Some(278);
    assert_eq!(guess(&plan, &[same]), Some(4278));
}

#[test]
fn a_repeated_title_does_not_beat_the_number() {
    let promise = on_crunchyroll("The Promise", 2, 3, "3");
    let targets = [
        in_sonarr(2203, 2, 3, "A Promise"),
        in_sonarr(1108, 1, 8, "The Promise"),
    ];
    assert_eq!(guess(&promise, &targets), Some(2203));
}

#[test]
fn what_the_user_chose_is_never_changed() {
    let titles = ["A New Arrival", "A Quiet Dinner", "The Battle Begins"];
    let targets = first_season(&titles);
    let mut show = show(vec![numbered("1", "Show", &titles)]);
    let episodes = &mut show.seasons[0].episodes;
    episodes[0].sonarr_is_chosen = true;
    episodes[1].link(&targets[2]);
    episodes[1].sonarr_is_chosen = true;
    for anew in [false, true] {
        match_episodes(&mut show, &targets, "", anew);
        assert_eq!(ids(&show)[..2], [None, Some(103)]);
    }

    // Unless Sonarr no longer has it.
    match_episodes(&mut show, &targets[..2], "", false);
    assert_eq!(ids(&show), [None, Some(102), None]);
}
