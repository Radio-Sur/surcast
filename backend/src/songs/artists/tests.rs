use std::time::{Duration, Instant};

use super::*;

fn split(credit: &str) -> Vec<String> {
    split_artists(credit, &ArtistNames::default())
}

#[test]
fn credits_are_taken_apart() {
    let long_list = "Avicii, Aloe Blacc & Dan Tyminski feat. Mike Posner";
    let cases: &[(&str, &[&str])] = &[
        // Every separator
        ("Oliver Heldens / Hi-Lo", &["Oliver Heldens", "Hi-Lo"]),
        ("Oliver Heldens, Hi-Lo", &["Oliver Heldens", "Hi-Lo"]),
        ("Oliver Heldens; Hi-Lo", &["Oliver Heldens", "Hi-Lo"]),
        ("Oliver Heldens;Hi-Lo", &["Oliver Heldens", "Hi-Lo"]),
        ("Sade,Adele", &["Sade", "Adele"]),
        ("David Guetta & Sia", &["David Guetta", "Sia"]),
        ("Armin van Buuren + Vini Vici", &["Armin van Buuren", "Vini Vici"]),
        ("Skrillex x Boys Noize", &["Skrillex", "Boys Noize"]),
        ("DON DIABLO X CID", &["DON DIABLO", "CID"]),
        ("Kaytranada × Anderson .Paak", &["Kaytranada", "Anderson .Paak"]),
        ("Metallica vs. Slayer", &["Metallica", "Slayer"]),
        ("Metallica VS Slayer", &["Metallica", "Slayer"]),
        ("Moby | Gregory Porter", &["Moby", "Gregory Porter"]),
        ("Moby // Sia", &["Moby", "Sia"]),
        ("Moby • Sia", &["Moby", "Sia"]),
        ("Moby\0Gregory Porter", &["Moby", "Gregory Porter"]),
        ("宇多田ヒカル、椎名林檎", &["宇多田ヒカル", "椎名林檎"]),
        ("宇多田ヒカル／椎名林檎", &["宇多田ヒカル", "椎名林檎"]),
        ("YOASOBI ＆ Ado，Eve", &["YOASOBI", "Ado", "Eve"]),
        // Guests and projects
        ("Santana feat. Rob Thomas", &["Santana", "Rob Thomas"]),
        ("Santana feat Rob Thomas", &["Santana", "Rob Thomas"]),
        ("Santana ft. Rob Thomas", &["Santana", "Rob Thomas"]),
        ("Santana Ft Rob Thomas", &["Santana", "Rob Thomas"]),
        ("Santana Featuring Rob Thomas", &["Santana", "Rob Thomas"]),
        ("Santana feat.Rob Thomas", &["Santana", "Rob Thomas"]),
        ("Santana (feat. Rob Thomas)", &["Santana", "Rob Thomas"]),
        ("Santana [ft. Rob Thomas]", &["Santana", "Rob Thomas"]),
        ("Santana（feat. Rob Thomas）", &["Santana", "Rob Thomas"]),
        ("Santana (feat. Rob Thomas", &["Santana", "Rob Thomas"]),
        ("Moby (feat. Sia) & Zedd", &["Moby", "Sia", "Zedd"]),
        ("Moby (feat. Sia & Zedd)", &["Moby", "Sia", "Zedd"]),
        ("Kygo (with Selena Gomez)", &["Kygo", "Selena Gomez"]),
        ("Kygo with Selena Gomez", &["Kygo with Selena Gomez"]),
        ("Moby w/ Sia", &["Moby", "Sia"]),
        ("Armin van Buuren pres. Rising Star", &["Armin van Buuren", "Rising Star"]),
        ("Armin van Buuren presents Rising Star", &["Armin van Buuren", "Rising Star"]),
        // Lists
        (long_list, &["Avicii", "Aloe Blacc", "Dan Tyminski", "Mike Posner"]),
        ("Avicii, Aloe Blacc and Dan Tyminski", &["Avicii", "Aloe Blacc", "Dan Tyminski"]),
        ("Avicii, Aloe Blacc, and Dan Tyminski", &["Avicii", "Aloe Blacc", "Dan Tyminski"]),
        ("Avicii, Aloe Blacc, & Dan Tyminski", &["Avicii", "Aloe Blacc", "Dan Tyminski"]),
        (
            "Kayah, Edyta Górniak i Anna Maria Jopek",
            &["Kayah", "Edyta Górniak", "Anna Maria Jopek"],
        ),
        ("Sido, Bushido und Kool Savas", &["Sido", "Bushido", "Kool Savas"]),
        ("Shakira, Maluma y Ozuna", &["Shakira", "Maluma", "Ozuna"]),
        ("Nick Cave and Warren Ellis", &["Nick Cave and Warren Ellis"]),
        ("Huey and Dewey, Louie", &["Huey and Dewey", "Louie"]),
        (
            "Avicii, Sia and Zedd feat. Foxes and Grey",
            &["Avicii", "Sia", "Zedd", "Foxes and Grey"],
        ),
        // Punctuation of names
        ("AC/DC", &["AC/DC"]),
        ("AC/DC / Queen", &["AC/DC", "Queen"]),
        ("R&B Allstars", &["R&B Allstars"]),
        ("W&W x Armin van Buuren", &["W&W", "Armin van Buuren"]),
        ("&ME, Rampa, Adam Port", &["&ME", "Rampa", "Adam Port"]),
        ("M|A|R|R|S", &["M|A|R|R|S"]),
        ("10,000 Maniacs", &["10,000 Maniacs"]),
        ("(G)I-DLE & Everglow", &["(G)I-DLE", "Everglow"]),
        ("Harry Connick, Jr.", &["Harry Connick, Jr."]),
        ("Sammy Davis, Jr. & Dean Martin", &["Sammy Davis, Jr.", "Dean Martin"]),
        ("Beatles, The", &["Beatles, The"]),
        ("Bob Marley, The Wailers", &["Bob Marley", "The Wailers"]),
        (
            "Swedish House Mafia (Axwell & Ingrosso)",
            &["Swedish House Mafia (Axwell & Ingrosso)"],
        ),
        ("Leona Lewis (X Factor)", &["Leona Lewis (X Factor)"]),
        ("Lil Nas X & Billy Ray Cyrus", &["Lil Nas X", "Billy Ray Cyrus"]),
        ("Malcolm X", &["Malcolm X"]),
        ("Ft. Worth Boys", &["Ft. Worth Boys"]),
        ("I Prevail, I Mother Earth", &["I Prevail", "I Mother Earth"]),
        // Bands behind a person
        ("Nick Cave & The Bad Seeds", &["Nick Cave & The Bad Seeds"]),
        ("Echo and the Bunnymen", &["Echo and the Bunnymen"]),
        ("Mike + The Mechanics", &["Mike + The Mechanics"]),
        ("Glenn Miller & His Orchestra", &["Glenn Miller & His Orchestra"]),
        ("Kool & The Gang, Nile Rodgers", &["Kool & The Gang", "Nile Rodgers"]),
        ("Sia, Echo and the Bunnymen", &["Sia", "Echo and the Bunnymen"]),
        ("Ariana Grande & The Weeknd", &["Ariana Grande", "The Weeknd"]),
        ("Bob & The Weeknd Band", &["Bob & The Weeknd Band"]),
        // Known names
        ("Earth, Wind & Fire", &["Earth, Wind & Fire"]),
        ("earth, wind and fire", &["earth, wind and fire"]),
        ("Queen, Earth, Wind & Fire", &["Queen", "Earth, Wind & Fire"]),
        ("Earth, Wind & Fire / Chic", &["Earth, Wind & Fire", "Chic"]),
        (
            "Earth, Wind & Fire Experience feat. Al McKay",
            &["Earth, Wind & Fire Experience", "Al McKay"],
        ),
        ("Tyler, The Creator & A$AP Rocky", &["Tyler, The Creator", "A$AP Rocky"]),
        ("Simon & Garfunkel", &["Simon & Garfunkel"]),
        ("Above & Beyond feat. Zoë Johnston", &["Above & Beyond", "Zoë Johnston"]),
        (
            "Calvin Harris, Florence + The Machine",
            &["Calvin Harris", "Florence + The Machine"],
        ),
        ("Florence & the Machine", &["Florence & the Machine"]),
        ("Crosby, Stills, Nash & Young", &["Crosby, Stills, Nash & Young"]),
        ("Hall & Oates", &["Hall & Oates"]),
        ("Uncle Sam & Dave Guetta", &["Uncle Sam", "Dave Guetta"]),
        ("Macklemore & Ryan Lewis", &["Macklemore", "Ryan Lewis"]),
        ("Les Paul & Mary Ford", &["Les Paul", "Mary Ford"]),
        // More than the name of a duo
        ("Lucas & Steve", &["Lucas & Steve"]),
        ("Lucas & Steve Aoki", &["Lucas", "Steve Aoki"]),
        ("Jesse & Joy Crookes, Sia", &["Jesse", "Joy Crookes", "Sia"]),
        ("Lucas & Steve (UK) & Sia", &["Lucas & Steve (UK)", "Sia"]),
        ("Mitch & Mitch Orchestra and Choir", &["Mitch & Mitch Orchestra and Choir"]),
        (
            "TOMORROW X TOGETHER feat. Jonas Brothers",
            &["TOMORROW X TOGETHER", "Jonas Brothers"],
        ),
        ("Sia, Tones and I", &["Sia", "Tones and I"]),
        ("Of Monsters and Men, Sia and Zedd", &["Of Monsters and Men", "Sia", "Zedd"]),
        ("Little Feat", &["Little Feat"]),
        ("Little Feat & Dr. John", &["Little Feat", "Dr. John"]),
        ("The Avener (UK) & Kadebostany", &["The Avener (UK)", "Kadebostany"]),
        ("Kayah & Raz, Dwa, Trzy", &["Kayah", "Raz, Dwa, Trzy"]),
        ("Mitch & Mitch", &["Mitch & Mitch"]),
        ("2 + 1", &["2 + 1"]),
        ("Zespół Pieśni i Tańca Śląsk", &["Zespół Pieśni i Tańca Śląsk"]),
        // Their other spellings
        ("Earth Wind & Fire", &["Earth Wind & Fire"]),
        ("Earth, Wind, & Fire feat. Sia", &["Earth, Wind, & Fire", "Sia"]),
        ("Sia / Emerson Lake and Palmer", &["Sia", "Emerson Lake and Palmer"]),
        ("Crosby, Stills, Nash, and Young", &["Crosby, Stills, Nash, and Young"]),
        ("nothing,nowhere.", &["nothing,nowhere."]),
        ("nothing, nowhere & Sia", &["nothing, nowhere", "Sia"]),
        ("Showbiz & A.G", &["Showbiz & A.G"]),
        ("Layo and Bushwacka", &["Layo and Bushwacka"]),
        ("Of Mice & Men", &["Of Mice & Men"]),
        ("Sia, Of Mice and Men", &["Sia", "Of Mice and Men"]),
        ("Angels & Airwaves", &["Angels & Airwaves"]),
        ("Chloe x Halle", &["Chloe x Halle"]),
        ("Kalwi & Remi", &["Kalwi & Remi"]),
        // The same name twice is one act.
        ("Years & Years", &["Years & Years"]),
        ("Ich + Ich", &["Ich + Ich"]),
        ("Years & Years feat. MNEK", &["Years & Years", "MNEK"]),
        ("Kylie Minogue, Years & Years & Zedd", &["Kylie Minogue", "Years & Years", "Zedd"]),
        ("Sia, Zedd and Foo Bar & foo bar", &["Sia", "Zedd", "Foo Bar & foo bar"]),
        ("Sia, Foo Bar and Foo Bar", &["Sia", "Foo Bar and Foo Bar"]),
        ("Sia, Zedd and Moby & Ich & Ich", &["Sia", "Zedd", "Moby", "Ich & Ich"]),
        ("Jack & Jack Johnson", &["Jack", "Jack Johnson"]),
        // Spaces, empty parts and repetitions
        ("  Moby  &   Sia  ", &["Moby", "Sia"]),
        ("Moby\u{a0}/\u{3000}Sia", &["Moby", "Sia"]),
        ("Moby\u{200b} / \u{feff}Sia", &["Moby", "Sia"]),
        ("Moby / / Sia", &["Moby", "Sia"]),
        ("; Moby ;; Sia ,", &["Moby", "Sia"]),
        ("Moby, feat. Skylar Grey", &["Moby", "Skylar Grey"]),
        ("Moby &", &["Moby"]),
        ("& Moby", &["Moby"]),
        ("Moby, MOBY / moby", &["Moby"]),
        ("Moby", &["Moby"]),
        ("", &[]),
        (" \u{a0} ", &[]),
        // Nothing but separators is a name.
        ("/", &["/"]),
        ("&", &["&"]),
    ];
    for (credit, expected) in cases {
        assert_eq!(split(credit), *expected, "{credit:?}");
    }
}

#[test]
fn own_names_stay_whole_anywhere() {
    let names = ArtistNames::new(&[
        "Kasia, Basia i Spółka".into(),
        "Macklemore & Ryan Lewis".into(),
        "The Wombats".into(),
    ]);
    for (credit, expected) in [
        ("kasia, basia & spółka", vec!["kasia, basia & spółka"]),
        ("Sia / Kasia, Basia i Spółka / Zedd", vec!["Sia", "Kasia, Basia i Spółka", "Zedd"]),
        (
            "Macklemore  and  Ryan Lewis feat. Wanz",
            vec!["Macklemore  and  Ryan Lewis", "Wanz"],
        ),
        ("Sia & The Wombats", vec!["Sia", "The Wombats"]),
        // The built-in ones still count.
        ("Simon & Garfunkel, Sia", vec!["Simon & Garfunkel", "Sia"]),
        ("Kasia, Basia", vec!["Kasia", "Basia"]),
    ] {
        assert_eq!(split_artists(credit, &names), expected, "{credit}");
    }
}

#[test]
fn every_built_in_name_stays_whole() {
    for name in BUILT_IN {
        assert_eq!(split(name), [*name]);
        assert_eq!(split(&format!("Queen / {name}, Sia")), ["Queen", name, "Sia"]);
    }
}

#[test]
fn long_credits_take_no_quadratic_time() {
    let started = Instant::now();
    let many: String = (0..50_000).map(|number| format!("Artist {number}, ")).collect();
    assert_eq!(split(&many).len(), 50_000);
    for part in [
        "(",
        ")",
        "(feat. ",
        "a, b and ",
        "x ",
        "& the ",
        "feat. ",
        ", ",
        "Earth, Wind & ",
        "a (b) ",
        "a & a ",
        "the & ",
    ] {
        assert!(!split(&part.repeat(50_000)).is_empty(), "{part}");
    }
    assert!(started.elapsed() < Duration::from_secs(20), "{:?}", started.elapsed());
}

#[test]
fn lines_of_dj_software_are_split_at_the_first_dash() {
    for (line, expected) in [
        ("Moby - Porcelain", Some(("Moby", "Porcelain"))),
        ("Hi-Lo – Turn Me On - Edit", Some(("Hi-Lo", "Turn Me On - Edit"))),
        ("Moby — Porcelain", Some(("Moby", "Porcelain"))),
        ("  Moby -  Porcelain ", Some(("Moby", "Porcelain"))),
        ("Hi-Lo", None),
        (" - Porcelain", None),
        ("Moby - ", None),
        ("", None),
    ] {
        assert_eq!(split_line(line), expected, "{line:?}");
    }
}
