//! Takes a credit such as `A, B & C feat. D` apart into its artists.
//!
//! The result depends on nothing but the credit and the names that are known
//! to contain separators, so the same credit gives the same list everywhere.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use crate::errors::{AppError, DbResult};

/// Names that are never split, wherever they stand in a credit. `&`, `+` and
/// words for "and" are the same here, and commas and dots behind words may be
/// missing. `X & the ...` and `X & X` need no entry; the names with an article
/// stand here because they join others: `Ariana Grande & The Weeknd` are two.
/// Two artists who are credited on their own as well do not belong here:
/// administrators can add names, but not take these away.
const BUILT_IN: &[&str] = &[
    // With commas
    "Beck, Bogert & Appice",
    "Bell, Book & Candle",
    "Black Country, New Road",
    "Blood, Sweat & Tears",
    "Crosby, Stills & Nash",
    "Crosby, Stills, Nash & Young",
    "Dave Dee, Dozy, Beaky, Mick & Tich",
    "Dino, Desi & Billy",
    "Earth, Wind & Fire",
    "Emerson, Lake & Palmer",
    "Emerson, Lake & Powell",
    "Faith, Hope & Charity",
    "Fear, and Loathing in Las Vegas",
    "Goodnight, Texas",
    "Hamilton, Joe Frank & Reynolds",
    "Lambert, Hendricks & Ross",
    "McGuinn, Clark & Hillman",
    "Medeski, Martin & Wood",
    "Men, Women & Children",
    "Nothing, Nowhere",
    "Now, Now",
    "Oh, Hiroshima",
    "Oh, Sleeper",
    "Peter, Bjorn and John",
    "Peter, Paul & Mary",
    "Peter, Sue & Marc",
    "Stock, Aitken & Waterman",
    "The Good, the Bad & the Queen",
    "Tony, Toni, Toné",
    "Tyler, The Creator",
    "West, Bruce & Laing",
    // Duos and bands
    "8Ball & MJG",
    "Above & Beyond",
    "Acda & De Munnik",
    "Alex & Sierra",
    "Alexis & Fido",
    "Althea & Donna",
    "Aly & AJ",
    "Aly & Fila",
    "Amadou & Mariam",
    "Andy & Lucas",
    "Angel & Khriz",
    "Angels & Airwaves",
    "Angus & Julia Stone",
    "Ant & Dec",
    "Ashford & Simpson",
    "Audio88 & Yassin",
    "Baby Rasta & Gringo",
    "Bars and Melody",
    "Belle & Sebastian",
    "Benji & Fede",
    "Between the Buried and Me",
    "Big & Rich",
    "Bigflo & Oli",
    "Blank & Jones",
    "Block & Crown",
    "Bob & Earl",
    "Bob & Marcia",
    "Boy & Bear",
    "Brewer & Shipley",
    "Brian & Michael",
    "Brick & Lace",
    "Brooks & Dunn",
    "Bruno & Marrone",
    "C & C Music Factory",
    "Cali y El Dandee",
    "Camo & Krooked",
    "Captain & Tennille",
    "Celo & Abdi",
    "Chad & Jeremy",
    "Chage and Aska",
    "Chaka Demus & Pliers",
    "Charles & Eddie",
    "Chas & Dave",
    "Chase & Status",
    "Cheech & Chong",
    "Chino & Nacho",
    "Chitãozinho & Xororó",
    "Cindy & Bert",
    "Coheed and Cambria",
    "César Menotti & Fabiano",
    "D-Block & S-te-Fan",
    "Dailey & Vincent",
    "Dan + Shay",
    "Daryl Hall & John Oates",
    "Daryl Hall & Oates",
    "Dave & Ansel Collins",
    "Delaney & Bonnie",
    "Dick & Dee Dee",
    "Donny & Marie",
    "Dyland & Lenny",
    "Esther & Abi Ofarim",
    "Evan & Jaron",
    "Fernando & Sorocaba",
    "Ferrante & Teicher",
    "Filo & Peri",
    "Flatt & Scruggs",
    "Flo & Eddie",
    "Foster & Lloyd",
    "Frankey & Sandrino",
    "Friend & Lover",
    "Gabriel & Dresden",
    "Gamper & Dadoni",
    "Garfunkel & Oates",
    "Godley & Creme",
    "Guns & Roses",
    "Haley & Michaels",
    "Hall & Oates",
    "Hearts & Colors",
    "Hector & Tito",
    "Henrique & Juliano",
    "Homer & Jethro",
    "Hue & Cry",
    "Huss & Hodn",
    "Ian & Sylvia",
    "Ike & Tina Turner",
    "Inez & Charlie Foxx",
    "Iron & Wine",
    "Jam & Spoon",
    "James & Bobby Purify",
    "Jan & Dean",
    "Jesse & Joy",
    "Jim & Jesse",
    "Joey + Rory",
    "Johnnie & Jack",
    "Jonathan & Charlotte",
    "Jorge & Mateus",
    "Jowell & Randy",
    "João Bosco & Vinicius",
    "Judy and Mary",
    "K-Ci & JoJo",
    "Kate & Anna McGarrigle",
    "Keith & Kristyn Getty",
    "Keith & Tex",
    "Klaus & Klaus",
    "Krept & Konan",
    "Kruder & Dorfmeister",
    "Kyau & Albert",
    "Layo & Bushwacka!",
    "Leandro & Leonardo",
    "Lexy & K-Paul",
    "Lights & Motion",
    "Lisa Lisa & Cult Jam",
    "Loggins & Messina",
    "Love and Death",
    "Love and Rockets",
    "Love and Theft",
    "Lucas & Steve",
    "Lush & Simon",
    "Maddie & Tae",
    "Maiara & Maraisa",
    "Marcus & Martinus",
    "Marshall & Alexander",
    "Matheus & Kauan",
    "Matisse & Sadko",
    "Matrix & Futurebound",
    "Matt & Kim",
    "Mau y Ricky",
    "Max & Harvey",
    "McFadden & Whitehead",
    "Me & My",
    "Megan & Liz",
    "Mel & Kim",
    "Mel & Tim",
    "Merk & Kremont",
    "Michigan & Smiley",
    "Mickey & Sylvia",
    "Milk & Sugar",
    "Monchy & Alexandra",
    "Mouth & MacNeal",
    "Mumford & Sons",
    "Myon & Shane 54",
    "Nalin & Kane",
    "Nat & Alex Wolff",
    "Nice & Smooth",
    "Nick & Simon",
    "Nico & Vinz",
    "Nik & Jay",
    "Nina & Frederik",
    "Of Mice & Men",
    "Of Monsters and Men",
    "Ollie & Jerry",
    "Paola & Chiara",
    "Pat & Mick",
    "Paul & Paula",
    "Peaches & Herb",
    "Penny and Sparrow",
    "Pepsi & Shirlie",
    "Peter & Gordon",
    "Peter & Sloane",
    "Peters & Lee",
    "Phats & Small",
    "Pig & Dan",
    "PJ & Duncan",
    "Pride & Glory",
    "R.K.M & Ken-Y",
    "Rebecca & Fiona",
    "René & Angela",
    "Renée & Renato",
    "Rhythm & Sound",
    "Richard & Linda Thompson",
    "Robson & Jerome",
    "Rodrigo y Gabriela",
    "Salt & Pepa",
    "Sam & Dave",
    "Samir & Viktor",
    "Sandy & Junior",
    "Sanford & Townsend",
    "Santo & Johnny",
    "Saskia & Serge",
    "Seals & Crofts",
    "She & Him",
    "Shirley & Lee",
    "Shovels & Rope",
    "Showbiz & A.G.",
    "Shut Up and Dance",
    "Simon & Garfunkel",
    "Simone & Simaria",
    "Sly & Robbie",
    "Sonny & Cher",
    "Steely & Clevie",
    "Stone & Charden",
    "Sultan & Ned Shepard",
    "Sultan & Shepard",
    "Sunnery James & Ryan Marciano",
    "Super8 & Tab",
    "Suzan & Freek",
    "Tegan and Sara",
    "The Naked and Famous",
    "Tiger & Woods",
    "Tones and I",
    "Tube & Berger",
    "Tuck & Patti",
    "Victor & Leo",
    "Wisin & Yandel",
    "Young T & Bugsey",
    "Zager & Evans",
    "Zezé Di Camargo & Luciano",
    "Zion & Lennox",
    "Zé Neto & Cristiano",
    "Ñejo & Dálmata",
    // With other words that link names elsewhere
    "Chloe x Halle",
    "Florence + The Machine",
    "Little Feat",
    "Tomorrow X Together",
    "X Ambassadors",
    // Polish
    "2 + 1",
    "Andrzej i Eliza",
    "Ballady i Romanse",
    "Ivan i Delfin",
    "Kalwi & Remi",
    "Marek i Wacek",
    "Mitch & Mitch",
    "Mitch & Mitch Orchestra",
    "Mitch & Mitch Orchestra and Choir",
    "Pablopavo i Ludziki",
    "Paula i Karol",
    "Raz, Dwa, Trzy",
    "Zespół Pieśni i Tańca Mazowsze",
    "Zespół Pieśni i Tańca Śląsk",
    // With an article, on their own
    "The Alchemist",
    "The Avener",
    "The Beatles",
    "The Black Eyed Peas",
    "The Blaze",
    "The Bloody Beetroots",
    "The Chainsmokers",
    "The Chemical Brothers",
    "The Crystal Method",
    "The Game",
    "The Him",
    "The Kid Laroi",
    "The Killers",
    "The Knocks",
    "The Magician",
    "The Notorious B.I.G.",
    "The Prodigy",
    "The Rolling Stones",
    "The Roots",
    "The Script",
    "The Streets",
    "The Weeknd",
];

static BUILT_IN_INDEX: LazyLock<NameIndex> = LazyLock::new(|| NameIndex::new(BUILT_IN));

/// What follows the first word of a name.
#[derive(Debug)]
struct Rest {
    /// Without commas.
    words: Vec<String>,
    /// Whether there are any in the name. Then a credit may have them in other
    /// places, or not at all: `Earth Wind, & Fire`.
    commas: bool,
}

impl Rest {
    /// How many of the words, from the first one on, are this.
    fn length_in(&self, words: &[String]) -> Option<usize> {
        let mut at = 0;
        for expected in &self.words {
            if self.commas && words.get(at).is_some_and(|word| word == ",") {
                at += 1;
            }
            if words.get(at)? != expected {
                return None;
            }
            at += 1;
        }
        Some(at)
    }
}

/// Names by their first word.
#[derive(Debug, Default)]
struct NameIndex(HashMap<String, Vec<Rest>>);

impl NameIndex {
    fn new<S: AsRef<str>>(names: &[S]) -> Self {
        let mut index: HashMap<String, Vec<Rest>> = HashMap::new();
        for name in names {
            let mut tokens = lex(name.as_ref());
            let all = tokens.len();
            tokens.retain(|token| token.kind != Kind::Comma);
            let commas = tokens.len() < all;
            let mut words = tokens.into_iter().map(|token| fold(token.text));
            if let Some(first) = words.next() {
                index.entry(first).or_default().push(Rest {
                    words: words.collect(),
                    commas,
                });
            }
        }
        Self(index)
    }

    /// How many of the words, from the first one on, are a name; 0 for none.
    /// `ends` tells whether a name can end after so many words. Names with
    /// commas may go on: `Earth, Wind & Fire Experience`.
    fn longest(&self, words: &[String], ends: impl Fn(usize) -> bool) -> usize {
        words
            .split_first()
            .and_then(|(first, rest)| {
                let names = self.0.get(first)?.iter();
                names
                    .filter_map(|name| {
                        let length = name.length_in(rest)? + 1;
                        (name.commas || ends(length)).then_some(length)
                    })
                    .max()
            })
            .unwrap_or(0)
    }
}

/// The names that are never split: the built-in ones and those of the
/// administrators. The default has only the built-in ones.
#[derive(Debug, Default)]
pub(crate) struct ArtistNames {
    own: NameIndex,
}

impl ArtistNames {
    pub(crate) async fn load<'e>(db: impl sqlx::PgExecutor<'e>) -> Result<Self, AppError> {
        let names: Vec<String> = sqlx::query_scalar("SELECT name FROM artist_names")
            .fetch_all(db)
            .await
            .db_error("failed to load artist names")?;
        Ok(Self::new(&names))
    }

    pub(crate) fn new(names: &[String]) -> Self {
        Self {
            own: NameIndex::new(names),
        }
    }

    fn longest(&self, words: &[String], ends: impl Fn(usize) -> bool) -> usize {
        self.own.longest(words, &ends).max(BUILT_IN_INDEX.longest(words, &ends))
    }
}

/// SQL for the artists of a row of `table`, an alias that has `artist` and
/// `artists`: the credit counts as one artist until somebody split it.
pub(crate) fn artists_sql(table: &str) -> String {
    format!(
        "(CASE WHEN cardinality({table}.artists) > 0 THEN {table}.artists \
         WHEN btrim({table}.artist) <> '' THEN ARRAY[{table}.artist]::text[] ELSE '{{}}'::text[] END)"
    )
}

/// SQL condition: songs of `table` by the artist that the expression `artist`
/// names, as one of several or as the whole credit. Case does not matter. Both
/// halves have an index.
pub(crate) fn by_artist_sql(table: &str, artist: &str) -> String {
    format!("(artist_keys({table}.artists) @> ARRAY[lower({artist}::text)] OR lower({table}.artist) = lower({artist}::text))")
}

/// Credit and title of a line such as `Artist - Title`, as DJ software sends it.
pub(crate) fn split_line(line: &str) -> Option<(&str, &str)> {
    let (at, length) = [" - ", " – ", " — "]
        .iter()
        .filter_map(|dash| line.find(dash).map(|at| (at, dash.len())))
        .min()?;
    let (credit, title) = (line[..at].trim(), line[at + length..].trim());
    (!credit.is_empty() && !title.is_empty()).then_some((credit, title))
}

/// What makes two spellings of a name the same artist.
pub(crate) fn name_key(name: &str) -> String {
    let mut key = String::with_capacity(name.len());
    for word in name.split(is_space).filter(|word| !word.is_empty()) {
        if !key.is_empty() {
            key.push(' ');
        }
        key.extend(word.chars().flat_map(char::to_lowercase));
    }
    key
}

/// Trims names, and drops empty ones and repetitions; the order stays.
pub(crate) fn clean_names<S: AsRef<str>>(names: impl IntoIterator<Item = S>) -> Vec<String> {
    let mut seen = HashSet::new();
    names
        .into_iter()
        .filter_map(|name| {
            let name = name.as_ref().trim_matches(|c: char| is_space(c) || c == '\0');
            (!name.is_empty() && seen.insert(name_key(name))).then(|| name.replace('\0', " "))
        })
        .collect()
}

/// The artists of a credit, the main one first.
pub(crate) fn split_artists(credit: &str, names: &ArtistNames) -> Vec<String> {
    let tokens = lex(credit);
    let separators = find_separators(&tokens, names);
    let mut parts = Vec::new();
    let mut part: Option<(usize, usize)> = None;
    for (token, separator) in tokens.iter().zip(separators) {
        if separator {
            parts.extend(part.take());
        } else {
            let start = part.map_or(token.start, |(start, _)| start);
            part = Some((start, token.start + token.text.len()));
        }
    }
    parts.extend(part);
    if parts.is_empty() {
        // Nothing but separators: then they are the name.
        return clean_names([credit]);
    }
    clean_names(parts.into_iter().map(|(start, end)| &credit[start..end]))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Word,
    /// Separates always.
    Hard,
    Comma,
    /// `&` and `+`, unless a band follows: `X & the Ys`.
    Amp,
    /// `x`, `vs.`, `pres.`: only with a name on both sides.
    Between,
    /// `feat.` and its spellings.
    Feature,
    /// `with`: only at the beginning of brackets.
    With,
    /// Words for "and": only before the last name of a list with commas.
    And,
    Open,
    Close,
}

struct Token<'a> {
    start: usize,
    text: &'a str,
    kind: Kind,
}

fn is_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\u{200b}' | '\u{2060}' | '\u{feff}')
}

fn lex(credit: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let mut word: Option<usize> = None;
    let mut before: Option<char> = None;
    let mut chars = credit.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let digit = |c: Option<char>| c.is_some_and(|c| c.is_ascii_digit());
        let kind = match c {
            '\0' | ';' | '；' | '／' | '｜' => Some(Kind::Hard),
            // `10,000 Maniacs`
            ',' if digit(before) && digit(chars.peek().map(|&(_, next)| next)) => None,
            ',' | '，' | '、' => Some(Kind::Comma),
            '(' | '[' | '（' | '［' | '【' => Some(Kind::Open),
            ')' | ']' | '）' | '］' | '】' => Some(Kind::Close),
            _ => None,
        };
        if kind.is_some() || is_space(c) {
            if let Some(start) = word.take() {
                push_word(&mut tokens, start, &credit[start..at]);
            }
        } else if word.is_none() {
            word = Some(at);
        }
        if let Some(kind) = kind {
            tokens.push(Token {
                start: at,
                text: &credit[at..at + c.len_utf8()],
                kind,
            });
        }
        before = Some(c);
    }
    if let Some(start) = word {
        push_word(&mut tokens, start, &credit[start..]);
    }
    tokens
}

fn push_word<'a>(tokens: &mut Vec<Token<'a>>, start: usize, text: &'a str) {
    // `feat.Name`
    for marker in ["feat.", "ft."] {
        let glued = text.get(..marker.len()).is_some_and(|head| head.eq_ignore_ascii_case(marker));
        if glued && text[marker.len()..].starts_with(char::is_alphanumeric) {
            let (marker, name) = text.split_at(marker.len());
            tokens.push(Token {
                start,
                text: marker,
                kind: Kind::Feature,
            });
            tokens.push(Token {
                start: start + marker.len(),
                text: name,
                kind: Kind::Word,
            });
            return;
        }
    }
    let kind = match text.to_lowercase().as_str() {
        "/" | "//" | "|" | "||" | "•" => Kind::Hard,
        "&" | "＆" | "+" | "＋" => Kind::Amp,
        "x" | "×" | "vs" | "vs." | "pres" | "pres." | "presents" => Kind::Between,
        "feat" | "feat." | "ft" | "ft." | "featuring" | "w/" => Kind::Feature,
        "with" => Kind::With,
        "and" | "i" | "und" | "y" => Kind::And,
        _ => Kind::Word,
    };
    tokens.push(Token { start, text, kind });
}

/// The form in which words are compared with known names.
fn fold(text: &str) -> String {
    let lower = text.to_lowercase();
    match lower.as_str() {
        "＆" | "+" | "＋" | "and" | "i" | "und" | "y" => "&".into(),
        "，" | "、" => ",".into(),
        "×" => "x".into(),
        _ => {
            let bare = lower.trim_end_matches(['.', '!']);
            let word = if bare.is_empty() { lower.as_str() } else { bare };
            word.replace(['’', '‘', '`', '´'], "'")
        }
    }
}

/// The closing bracket of each opening one.
fn bracket_pairs(tokens: &[Token]) -> Vec<Option<usize>> {
    let mut pairs = vec![None; tokens.len()];
    let mut open = Vec::new();
    for (at, token) in tokens.iter().enumerate() {
        match token.kind {
            Kind::Open => open.push(at),
            Kind::Close => {
                if let Some(start) = open.pop() {
                    pairs[start] = Some(at);
                }
            }
            _ => {}
        }
    }
    pairs
}

/// Words of a name that can stand twice in a band. Keeps long credits fast.
const MAX_REPEATED: usize = 8;

struct Credit<'a> {
    tokens: &'a [Token<'a>],
    words: Vec<String>,
    names: &'a ArtistNames,
}

impl Credit<'_> {
    fn known(&self, at: usize) -> usize {
        // `Lucas & Steve Aoki` are not `Lucas & Steve`.
        let ends = |length: usize| self.kind(at + length) != Some(Kind::Word);
        self.words.get(at..).map_or(0, |words| self.names.longest(words, ends))
    }

    fn kind(&self, at: usize) -> Option<Kind> {
        self.tokens.get(at).map(|token| token.kind)
    }

    fn word(&self, at: usize) -> &str {
        self.words.get(at).map_or("", String::as_str)
    }

    /// Whether a name can begin here.
    fn begins_name(&self, at: usize) -> bool {
        match self.kind(at) {
            Some(Kind::Word | Kind::Open | Kind::With) => true,
            // `I Prevail`
            Some(Kind::And) => self.tokens[at].text.starts_with(char::is_uppercase) || self.known(at) > 0,
            Some(_) => self.known(at) > 0,
            None => false,
        }
    }

    /// Whether the link at this place belongs to a band: `X & the Ys`.
    fn joins_band(&self, at: usize) -> bool {
        matches!(self.word(at + 1), "the" | "his" | "her") && self.known(at + 1) == 0
    }

    /// Whether the same name stands before and behind the link, which is one
    /// act then: `Years & Years`.
    fn repeats(&self, start: usize, at: usize) -> bool {
        let name = &self.words[start..at];
        (1..=MAX_REPEATED).contains(&name.len())
            && self.words[at + 1..].starts_with(name)
            && self.kind(at + 1 + name.len()) != Some(Kind::Word)
    }

    /// `Harry Connick, Jr.` and `Beatles, The`
    fn is_part_of_name(&self, comma: usize) -> bool {
        match self.word(comma + 1) {
            "jr" | "sr" => true,
            "the" => self.kind(comma + 2) != Some(Kind::Word) && self.known(comma + 1) == 0,
            _ => false,
        }
    }

    /// Whether brackets hold artists: `(feat. B)`, but not `(UK)`.
    fn holds_artists(&self, open: usize) -> bool {
        let marker = open + 1;
        let marked = match self.kind(marker) {
            Some(Kind::Feature | Kind::With) => true,
            Some(Kind::Amp) => !self.joins_band(marker),
            // `(X Factor)`
            Some(Kind::Between) => self.tokens[marker].text != "X",
            _ => false,
        };
        marked && self.known(marker) == 0 && self.begins_name(marker + 1)
    }
}

/// Which of the tokens stand between names.
fn find_separators(tokens: &[Token], names: &ArtistNames) -> Vec<bool> {
    let credit = Credit {
        tokens,
        words: tokens.iter().map(|token| fold(token.text)).collect(),
        names,
    };
    let pairs = bracket_pairs(tokens);
    let mut separators = vec![false; tokens.len()];
    // Of the list that ends at the next separator other than `,` and `&`.
    let mut commas = false;
    let mut last_and: Option<usize> = None;
    // Where the current name begins, unless `last_and` separates.
    let mut start = 0;
    let mut at = 0;
    while at < tokens.len() {
        let previous = at.checked_sub(1).map(|previous| (tokens[previous].kind, separators[previous]));
        if !matches!(previous, Some((Kind::Word | Kind::Close, false))) {
            let known = credit.known(at);
            if known > 0 {
                at += known;
                continue;
            }
        }
        let after_name = previous.is_some_and(|(_, separator)| !separator);
        let in_brackets = previous == Some((Kind::Open, true));
        let next = credit.begins_name(at + 1);
        let text = tokens[at].text;
        let kind = tokens[at].kind;
        let separator = match kind {
            Kind::Word => false,
            Kind::Hard => true,
            Kind::Comma => !(after_name && credit.is_part_of_name(at)),
            Kind::Amp => {
                let start = last_and.map_or(start, |and| start.max(and + 1));
                !(after_name && (credit.joins_band(at) || credit.repeats(start, at)))
            }
            Kind::Between => next && (after_name || in_brackets),
            // `Ft. Worth`, `Little Feat`
            Kind::Feature if next => at > 0 || !text.to_ascii_lowercase().starts_with("ft"),
            Kind::Feature => text.ends_with('.'),
            Kind::With => in_brackets,
            Kind::And if after_name => {
                if commas && next && !credit.joins_band(at) && !credit.repeats(start, at) {
                    last_and = Some(at);
                }
                false
            }
            // `A, B, and C`, but not `A, I Prevail`
            Kind::And => next && text.starts_with(char::is_lowercase) && matches!(previous, Some((Kind::Comma, _))),
            Kind::Open => {
                let artists = credit.holds_artists(at);
                match pairs[at] {
                    Some(close) if artists => separators[close] = true,
                    Some(close) => {
                        at = close + 1;
                        continue;
                    }
                    None => {}
                }
                artists
            }
            Kind::Close => separators[at],
        };
        separators[at] = separator;
        if separator {
            start = at + 1;
            match kind {
                Kind::Comma => {
                    commas = true;
                    last_and = None;
                }
                Kind::Amp | Kind::And => {}
                _ => {
                    commas = false;
                    if let Some(and) = last_and.take() {
                        separators[and] = true;
                    }
                }
            }
        }
        at += 1;
    }
    if let Some(and) = last_and {
        separators[and] = true;
    }
    separators
}

#[cfg(test)]
mod tests;
