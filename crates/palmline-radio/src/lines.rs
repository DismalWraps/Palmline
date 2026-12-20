//! What the spoken DJ says: lines made from templates and the songs' tags,
//! in English and German (`crate::speech` turns them into sound).
//!
//! - Three kinds ([`Kind`]): an intro over the start of the next song ("Next
//!   up, <title> by <artist>"), a back-announce of the song that just played
//!   ("That was ..."), and a station ident with the station's name; the
//!   idents have a few more for the time of day ([`Daypart`]).
//! - Written to be spoken: short sentences, fillers, questions and
//!   exclamations, commas and dashes where a presenter breathes.
//! - Many variants of each, so it does not sound canned: a song gets a few of
//!   them, spread over the list by a number of its own (the same each start,
//!   so the speech made once is found again), and [`Recent`] keeps the ones
//!   heard last from coming again soon.
//! - Titles and artists are cleaned before they are spoken ([`clean_title`],
//!   [`clean_artist`]): no brackets, no "feat.", no "Remastered 2011".
//! - [`Writer`] is where the lines come from; [`Templates`] is the one there
//!   is. A local language model could be another [`Writer`] later: what it
//!   writes is spoken and kept by its text like the templates' lines.

use std::collections::VecDeque;

use crate::schedule::Rng;

/// The language a station's DJ speaks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lang {
    En,
    De,
}

impl Lang {
    pub const ALL: [Lang; 2] = [Lang::En, Lang::De];

    /// The language of a tag such as `de`, `de-DE` or `en_US`; none for others.
    pub fn from_tag(tag: &str) -> Option<Lang> {
        let t = tag.trim().to_ascii_lowercase();
        let main = t.split(['-', '_']).next().unwrap_or_default();
        match main {
            "en" => Some(Lang::En),
            "de" => Some(Lang::De),
            _ => None,
        }
    }

    pub fn tag(self) -> &'static str {
        match self {
            Lang::En => "en",
            Lang::De => "de",
        }
    }
}

/// What a line is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Over the start of the next song.
    Intro,
    /// Between songs, about the one that just played.
    Back,
    /// Between songs: the station's name.
    Ident,
}

/// The time of day an ident may speak of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Daypart {
    Morning,
    Afternoon,
    Evening,
    Night,
}

impl Daypart {
    pub const ALL: [Daypart; 4] = [Daypart::Morning, Daypart::Afternoon, Daypart::Evening, Daypart::Night];

    /// 5 to 11 morning, 12 to 17 afternoon, 18 to 21 evening, else night.
    pub fn of_hour(hour: u8) -> Daypart {
        match hour % 24 {
            5..=11 => Daypart::Morning,
            12..=17 => Daypart::Afternoon,
            18..=21 => Daypart::Evening,
            _ => Daypart::Night,
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

/// A song as the DJ names it: its title and artist, cleaned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Song {
    pub title: String,
    pub artist: Option<String>,
}

impl Song {
    /// From the tags (`title`, `artist`), else from the file's name
    /// (`file`: its name without the extension).
    pub fn from_tags(title: Option<&str>, artist: Option<&str>, file: &str) -> Song {
        let title = match title.map(|t| clean_title(t, false)).filter(|t| !t.is_empty()) {
            Some(t) => t,
            None => clean_title(file, true),
        };
        let artist = artist.map(clean_artist).filter(|a| !a.is_empty());
        Song { title, artist }
    }
}

/// What lines are asked for.
#[derive(Debug, Clone)]
pub struct Ask<'a> {
    pub kind: Kind,
    pub lang: Lang,
    pub station: &'a str,
    /// The song, for intros and back-announces.
    pub song: Option<&'a Song>,
    /// For idents: the ones of this time of day instead of the plain ones.
    pub daypart: Option<Daypart>,
    /// How many different lines (idents: all there are, if more).
    pub count: usize,
    /// Spreads the lines over the variants: the same number gives the same lines.
    pub seed: u64,
}

/// One line to speak: `id` tells the variants of a kind apart (for
/// [`Recent`]), `text` is what is spoken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub id: u32,
    pub text: String,
}

/// Where the lines come from.
pub trait Writer: Send + Sync {
    /// Up to `ask.count` different lines for `ask`; fewer (or none) when it has no more.
    fn write(&self, ask: &Ask<'_>) -> Vec<Line>;
}

/// The lines from the templates below.
#[derive(Debug, Clone, Copy, Default)]
pub struct Templates;

impl Writer for Templates {
    fn write(&self, ask: &Ask<'_>) -> Vec<Line> {
        let list = templates(ask.lang, ask.kind, ask.daypart);
        let has_artist = ask.song.is_some_and(|s| s.artist.is_some());
        let needs_song = matches!(ask.kind, Kind::Intro | Kind::Back);
        if needs_song && ask.song.is_none() {
            return Vec::new();
        }
        // The templates that can be filled.
        let usable: Vec<usize> = (0..list.len()).filter(|&i| has_artist || !list[i].contains("{artist}")).collect();
        if usable.is_empty() || ask.count == 0 {
            return Vec::new();
        }
        let n = usable.len();
        let count = ask.count.min(n);
        // Evenly apart from a place the seed gives: different songs start at different places.
        let first = (ask.seed % n as u64) as usize;
        let mut picked: Vec<usize> = (0..count).map(|k| usable[(first + k * n / count) % n]).collect();
        picked.dedup();
        let base = id_base(ask.kind, ask.daypart);
        picked
            .into_iter()
            .map(|i| Line { id: base + i as u32, text: fill(list[i], ask.station, ask.song, ask.lang) })
            .collect()
    }
}

/// Where a kind's ids begin, so the ids of all kinds differ.
fn id_base(kind: Kind, daypart: Option<Daypart>) -> u32 {
    match (kind, daypart) {
        (Kind::Intro, _) => 0,
        (Kind::Back, _) => 1000,
        (Kind::Ident, None) => 2000,
        (Kind::Ident, Some(d)) => 3000 + 100 * d.index() as u32,
    }
}

/// A template with its places filled, made ready to be spoken.
pub fn fill(template: &str, station: &str, song: Option<&Song>, lang: Lang) -> String {
    let title = song.map_or("", |s| s.title.as_str());
    let artist = song.and_then(|s| s.artist.as_deref()).unwrap_or("");
    let text = template.replace("{station}", station.trim()).replace("{title}", title).replace("{artist}", artist);
    speakable(&text, lang)
}

/// Signs said as words, the spaces made even, and no full stop or comma
/// right after a title's own `!` or `?` ("Help!." is "Help!").
pub fn speakable(text: &str, lang: Lang) -> String {
    let and = match lang {
        Lang::En => " and ",
        Lang::De => " und ",
    };
    let t = text.replace(" & ", and).replace('&', and).replace(" + ", and).replace('_', " ");
    let mut out = String::with_capacity(t.len());
    for c in t.chars() {
        if matches!(c, '.' | ',') && out.ends_with(['!', '?']) {
            continue;
        }
        out.push(c);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Words in a trailing part (`- Remastered 2011`, `(Live)`) that mark it as
/// a note about the recording rather than part of the title.
const NOTES: &[&str] = &[
    "remaster", "version", "edit", "mix", "live", "mono", "stereo", "demo", "bonus", "deluxe", "anniversary", "acoustic",
    "instrumental", "single", "album", "explicit", "extended", "session", "recorded", "feat", "ft.", "featuring",
    "prod", "bearbeitung", "fassung",
];

/// A title as the DJ says it: without parts in brackets, without "feat. ...",
/// without a trailing " - Remastered 2011" and the like; `from_file` (the
/// title is a file's name) also leaves out a leading track number
/// ("01 - ", "07. ") and turns `_` into spaces.
pub fn clean_title(raw: &str, from_file: bool) -> String {
    let mut t = raw.replace('_', if from_file { " " } else { "_" });
    if from_file {
        t = strip_track_number(&t);
    }
    t = strip_brackets(&t);
    t = cut_featuring(&t);
    // A trailing " - <note>": cut when it is a note about the recording.
    while let Some(at) = t.rfind(" - ").or_else(|| t.rfind(" – ")) {
        let tail = t[at..].trim_start_matches([' ', '-', '–']).to_lowercase();
        let note = NOTES.iter().any(|w| tail.contains(w)) || tail.chars().any(|c| c.is_ascii_digit()) && tail.len() <= 24;
        if note && at > 0 {
            t.truncate(at);
        } else {
            break;
        }
    }
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    t.trim_matches(|c: char| c == '-' || c == '–' || c == ',' || c == ';' || c == ':' || c.is_whitespace()).to_owned()
}

/// An artist as the DJ says it: the main artist without "feat. ...", and
/// several in one tag (`A; B`, `A / B`) as `A & B`.
pub fn clean_artist(raw: &str) -> String {
    let t = strip_brackets(raw);
    let t = cut_featuring(&t);
    let parts: Vec<String> = t
        .split([';', '/', '\0'])
        .map(|p| p.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|p| !p.is_empty())
        .collect();
    parts.join(" & ")
}

/// Leaves out every part in `()`, `[]` or `{}` (nested too).
fn strip_brackets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    for c in text.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ if depth == 0 => out.push(c),
            _ => {}
        }
    }
    out
}

/// Cuts at " feat. ", " ft. ", " featuring " (any case).
fn cut_featuring(text: &str) -> String {
    // ASCII lower case keeps every byte where it was.
    let lower = text.to_ascii_lowercase();
    let at = [" feat. ", " feat ", " ft. ", " ft ", " featuring "].iter().filter_map(|m| lower.find(m)).min();
    match at {
        Some(i) => text[..i].to_owned(),
        None => text.to_owned(),
    }
}

/// "01 - Song", "07. Song", "3_Song" (after `_` became a space), "12 Song": the song.
fn strip_track_number(text: &str) -> String {
    let t = text.trim_start();
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 3 {
        return text.to_owned();
    }
    let rest = &t[digits..];
    let after = rest.trim_start_matches([' ', '.', '-', ')', '–']);
    // Something must be left, and a number with nothing between it and a
    // word ("99Luftballons") is part of the title.
    if after.is_empty() || after.len() == rest.len() {
        return text.to_owned();
    }
    after.to_owned()
}

/// Keeps the lines heard last, so that they do not come again soon.
#[derive(Debug, Clone, Default)]
pub struct Recent {
    ids: VecDeque<u32>,
}

/// How many lines of a kind are kept from coming again.
pub const RECENT: usize = 8;

impl Recent {
    /// One of `ids` at random, not one heard of the last [`RECENT`] when
    /// another is there; else the one heard longest ago. Noted as heard.
    pub fn pick(&mut self, rng: &mut Rng, ids: &[u32]) -> Option<usize> {
        if ids.is_empty() {
            return None;
        }
        let fresh: Vec<usize> = (0..ids.len()).filter(|&i| !self.ids.contains(&ids[i])).collect();
        let at = if fresh.is_empty() {
            // The one heard longest ago (the front of the list is the oldest).
            (0..ids.len()).min_by_key(|&i| self.ids.iter().position(|&x| x == ids[i]).unwrap_or(0)).unwrap_or(0)
        } else {
            fresh[rng.below(fresh.len())]
        };
        self.heard(ids[at]);
        Some(at)
    }

    pub fn heard(&mut self, id: u32) {
        self.ids.retain(|&x| x != id);
        self.ids.push_back(id);
        while self.ids.len() > RECENT {
            self.ids.pop_front();
        }
    }
}

/// The templates of a kind in a language. `{title}`, `{artist}` and
/// `{station}` are filled in; one with `{artist}` is left out for a song
/// without an artist.
pub fn templates(lang: Lang, kind: Kind, daypart: Option<Daypart>) -> &'static [&'static str] {
    match (lang, kind, daypart) {
        (Lang::En, Kind::Intro, _) => EN_INTRO,
        (Lang::En, Kind::Back, _) => EN_BACK,
        (Lang::En, Kind::Ident, None) => EN_IDENT,
        (Lang::En, Kind::Ident, Some(d)) => EN_DAY[d.index()],
        (Lang::De, Kind::Intro, _) => DE_INTRO,
        (Lang::De, Kind::Back, _) => DE_BACK,
        (Lang::De, Kind::Ident, None) => DE_IDENT,
        (Lang::De, Kind::Ident, Some(d)) => DE_DAY[d.index()],
    }
}

// Written to be spoken: short sentences, a filler now and then ("Alright",
// "So", "Okay"; "So", "Na", "Also"), questions and exclamations, and commas
// and dashes where a presenter would breathe (Piper pauses at both: an en
// dash, not a hyphen).

const EN_INTRO: &[&str] = &[
    "Alright – here's {artist} with {title}!",
    "Okay, next up: {title}, by {artist}.",
    "So, who's ready for {artist}? Here's {title}!",
    "Turn it up – this is {title}!",
    "Here we go. {artist}, {title}!",
    "You know this one? {title}, by {artist}.",
    "Right now on {station}, it's {artist} – {title}.",
    "Okay, keep it rolling. {title}!",
    "This one's a good one. {title}, by {artist}.",
    "Alright, eyes on the road – here's {title}.",
    "Fresh on {station}: {artist}, with {title}!",
    "Let's go! {title}, by {artist}.",
    "So, here's one for the drive. {title}.",
    "Coming up – {artist}! This is {title}.",
    "Okay, windows down. It's {title}!",
    "Ready? {artist}, {title}. Go!",
    "Here's a little {artist} for you. {title}.",
    "Alright, {station} keeps it going – {title}!",
    "Next on {station}? {title}, by {artist}.",
    "Stay with me – here comes {title}.",
    "One of my favourites, right here. {artist}, {title}!",
    "And now – {artist}!",
    "Okay, you'll like this one. {title}.",
    "Feel that? That's {title}, by {artist}.",
    "So, let's keep moving. Here's {artist}.",
    "Lean back, and enjoy. {title}.",
    "Here it is – {title}!",
    "Hands on the wheel, volume up. {artist}, with {title}!",
    "Alright, back to the music. {title}, from {artist}.",
    "No talking, just music. {title}!",
];

const EN_BACK: &[&str] = &[
    "That was {title}, by {artist}.",
    "{artist} there, with {title}. Nice.",
    "Oh, I love that one. {title}, by {artist}.",
    "So, that was {artist}. {title}.",
    "{title} – what a track! That was {artist}.",
    "Alright, that was {title}. You're on {station}.",
    "And that was {title}. Still with me?",
    "{artist}, everybody! That was {title}.",
    "Okay, that was {artist}, with {title}. More music in a moment.",
    "Hope you liked that one. {title}, by {artist}.",
    "That one was {title}. Good, right?",
    "{title}, from {artist} – right here on {station}.",
    "Always a good one. {artist}, {title}.",
    "You just heard {title}. And there's more to come.",
    "So – {title}. Still on {station}, still on the road.",
    "That was {title}. Lovely, wasn't it?",
    "Nice and easy. That was {artist}.",
    "Alright – {title}, by {artist}. Stay tuned.",
    "There it was. {title}.",
    "Okay! That was {title}, here on {station}.",
    "{title}. What a song, huh?",
    "Still smiling? That was {artist}, with {title}.",
    "Big tune. {title}, by {artist}!",
    "So, that was {title}. The next one's coming right up.",
    "That was {artist}. Great stuff!",
];

const EN_IDENT: &[&str] = &[
    "You're listening to {station}!",
    "This is {station}.",
    "{station} – only the good stuff.",
    "Stay tuned. This is {station}!",
    "{station}. All day, all night.",
    "Keep it locked – {station}!",
    "You're riding with {station}.",
    "More music, less talk. {station}.",
    "{station}. Your drive, your music.",
    "Don't touch that dial! It's {station}.",
    "Alright, here on {station}, the music keeps going.",
    "{station}. Turn it up!",
    "Right here, right now – {station}.",
    "Nonstop music on {station}.",
    "Thanks for tuning in to {station}!",
    "{station} is on the air.",
    "Who's driving? You are. Who's playing? {station}!",
    "Okay, quick one – you're on {station}.",
    "So, where are you headed? {station} is coming with you.",
    "This is {station}. Windows down, volume up!",
    "Feeling good? That's {station}.",
    "Hey, it's {station}. Let's ride.",
];

const EN_DAY: [&[&str]; 4] = [
    &[
        "Good morning! This is {station}.",
        "Rise and shine – you're on {station}!",
        "Morning drive on {station}. Coffee, anyone?",
        "Early start? {station} is with you.",
        "Coffee in one hand, wheel in the other. {station}!",
        "Wakey, wakey! It's {station}.",
        "Good morning, early birds! {station} is on.",
        "New day, new tunes. This is {station}.",
    ],
    &[
        "Good afternoon! You're listening to {station}.",
        "Afternoon on {station}. Keep rolling!",
        "Lunch break's over, the music isn't. {station}.",
        "This afternoon on {station}? More music.",
        "Afternoon traffic? {station} keeps you company.",
        "Sun's up, windows down. It's {station}!",
        "Halfway through the day – {station} is with you.",
        "Hey, afternoon crowd! This is {station}.",
    ],
    &[
        "Good evening! This is {station}.",
        "The evening drive, on {station}.",
        "The sun goes down, the volume goes up. {station}!",
        "Evening on {station}. Sit back.",
        "Heading out tonight? {station} is coming with you.",
        "Long day? Let {station} take it from here.",
        "Lights are coming on, all over town. This is {station}.",
        "Good evening, and welcome to {station}.",
    ],
    &[
        "Late night, on {station}.",
        "Still up? So are we. {station}.",
        "Night drive, on {station}.",
        "It's late, the roads are empty – and this is {station}.",
        "For the night owls – {station}.",
        "Quiet streets, good music. {station}.",
        "Easy now. It's late, and you're on {station}.",
        "Midnight, or close to it. {station} is still here.",
    ],
];

const DE_INTRO: &[&str] = &[
    "So – hier kommt {artist} mit {title}!",
    "Als Nächstes: {title}, von {artist}.",
    "Na, wer hat Lust auf {artist}? Hier ist {title}!",
    "Lauter machen – das ist {title}!",
    "Los geht's. {artist}, {title}!",
    "Kennst du den? {title}, von {artist}.",
    "Jetzt auf {station}: {artist} – {title}.",
    "Also, weiter geht's. {title}!",
    "Der ist richtig gut. {title}, von {artist}.",
    "So, Augen auf die Straße – hier ist {title}.",
    "Neu auf {station}: {artist}, mit {title}!",
    "Auf geht's! {title}, von {artist}.",
    "Also, einer für die Fahrt. {title}.",
    "Gleich kommt {artist}! Das ist {title}.",
    "Na, Fenster runter? Hier ist {title}!",
    "Bereit? {artist}, {title}. Los!",
    "Ein bisschen {artist} für dich. {title}.",
    "So, {station} bleibt dran – {title}!",
    "Was kommt jetzt auf {station}? {title}, von {artist}.",
    "Bleib dran – hier kommt {title}.",
    "Einer meiner Lieblinge, genau jetzt. {artist}, {title}!",
    "Und jetzt – {artist}!",
    "Also, der wird dir gefallen. {title}.",
    "Spürst du das? Das ist {title}, von {artist}.",
    "So, weiter im Text. Hier ist {artist}.",
    "Zurücklehnen und genießen. {title}.",
    "Da ist er – {title}!",
    "Hände ans Lenkrad, Lautstärke hoch. {artist}, mit {title}!",
    "Na gut, zurück zur Musik. {title}, von {artist}.",
    "Kein Gerede, nur Musik. {title}!",
];

const DE_BACK: &[&str] = &[
    "Das war {title}, von {artist}.",
    "{artist} war das, mit {title}. Schön.",
    "Ach, den mag ich. {title}, von {artist}.",
    "So, das war {artist}. {title}.",
    "{title} – was für ein Song! Das war {artist}.",
    "Also, das war {title}. Du hörst {station}.",
    "Und das war {title}. Noch dabei?",
    "{artist}, Leute! Das war {title}.",
    "So, das war {artist} mit {title}. Gleich geht's weiter.",
    "Hoffentlich hat's gefallen. {title}, von {artist}.",
    "Das eben war {title}. Gut, oder?",
    "{title}, von {artist} – hier auf {station}.",
    "Immer wieder gut. {artist}, {title}.",
    "Du hast gerade {title} gehört. Und es kommt noch mehr.",
    "So – {title}. Immer noch auf {station}, immer noch unterwegs.",
    "Das war {title}. Herrlich, oder?",
    "Ganz entspannt. Das war {artist}.",
    "Na – {title}, von {artist}. Bleib dran.",
    "Da war er. {title}.",
    "Okay! Das war {title}, hier auf {station}.",
    "{title}. Was für ein Song, was?",
    "Noch am Grinsen? Das war {artist}, mit {title}.",
    "Starker Track. {title}, von {artist}!",
    "So, das war {title}. Der nächste kommt gleich.",
    "Das war {artist}. Klasse!",
];

const DE_IDENT: &[&str] = &[
    "Du hörst {station}!",
    "Hier ist {station}.",
    "{station} – nur die guten Sachen.",
    "Bleib dran. Hier ist {station}!",
    "{station}. Den ganzen Tag, die ganze Nacht.",
    "Nicht wegschalten – {station}!",
    "Du fährst mit {station}.",
    "Mehr Musik, weniger Gerede. {station}.",
    "{station}. Deine Fahrt, deine Musik.",
    "Finger weg vom Knopf! Hier ist {station}.",
    "Also, hier auf {station} geht die Musik weiter.",
    "{station}. Mach lauter!",
    "Genau hier, genau jetzt – {station}.",
    "Musik ohne Pause auf {station}.",
    "Danke fürs Einschalten. {station}!",
    "{station} ist auf Sendung.",
    "Wer fährt? Du. Wer macht die Musik? {station}!",
    "Na, kurz zwischendurch – du hörst {station}.",
    "Also, wo geht's hin? {station} fährt mit.",
    "Hier ist {station}. Fenster runter, Musik an!",
    "Gute Laune? Das ist {station}.",
    "Hey, hier ist {station}. Ab geht's.",
];

const DE_DAY: [&[&str]; 4] = [
    &[
        "Guten Morgen! Hier ist {station}.",
        "Aufwachen – du hörst {station}!",
        "Der Morgen auf {station}. Schon Kaffee gehabt?",
        "Früh unterwegs? {station} ist dabei.",
        "Kaffee in der einen Hand, Lenkrad in der anderen. {station}!",
        "Raus aus den Federn! Hier ist {station}.",
        "Guten Morgen, ihr Frühaufsteher! {station} ist an.",
        "Neuer Tag, neue Musik. Hier ist {station}.",
    ],
    &[
        "Guten Tag! Du hörst {station}.",
        "Der Nachmittag auf {station}. Einfach weiterfahren!",
        "Die Mittagspause ist vorbei, die Musik nicht. {station}.",
        "Was gibt's heute Nachmittag auf {station}? Noch mehr Musik.",
        "Nachmittagsverkehr? {station} fährt mit.",
        "Sonne an, Fenster runter. Hier ist {station}!",
        "Halbzeit für heute – {station} ist dabei.",
        "Hallo, Nachmittag! Hier ist {station}.",
    ],
    &[
        "Guten Abend! Hier ist {station}.",
        "Die Abendfahrt, auf {station}.",
        "Die Sonne geht unter, die Lautstärke geht hoch. {station}!",
        "Feierabend auf {station}. Zurücklehnen.",
        "Heute Abend noch unterwegs? {station} kommt mit.",
        "Langer Tag? Ab jetzt übernimmt {station}.",
        "Überall gehen die Lichter an. Hier ist {station}.",
        "Guten Abend, und willkommen bei {station}.",
    ],
    &[
        "Spät in der Nacht, auf {station}.",
        "Noch wach? Wir auch. {station}.",
        "Nachtfahrt, auf {station}.",
        "Es ist spät, die Straßen sind leer – und das hier ist {station}.",
        "Für alle Nachteulen – {station}.",
        "Leere Straßen, gute Musik. {station}.",
        "Ganz ruhig. Es ist spät, und du hörst {station}.",
        "Mitternacht, oder fast. {station} ist noch da.",
    ],
];

#[cfg(test)]
mod tests {
    use super::*;

    fn song(title: &str, artist: Option<&str>) -> Song {
        Song { title: title.into(), artist: artist.map(Into::into) }
    }

    /// Every kind has at least 20 lines in each language, and enough without
    /// an artist; every time of day 8; every template fills (nothing in
    /// braces is left).
    #[test]
    fn there_are_many_lines_of_each_kind() {
        for lang in Lang::ALL {
            for kind in [Kind::Intro, Kind::Back, Kind::Ident] {
                let list = templates(lang, kind, None);
                assert!(list.len() >= 20, "{lang:?} {kind:?}: {}", list.len());
                if kind != Kind::Ident {
                    let without = list.iter().filter(|t| !t.contains("{artist}")).count();
                    assert!(without >= 8, "{lang:?} {kind:?}: {without} without an artist");
                }
            }
            for d in Daypart::ALL {
                assert!(templates(lang, Kind::Ident, Some(d)).len() >= 8);
            }
            let s = song("Night Drive", Some("The Testers"));
            for kind in [Kind::Intro, Kind::Back, Kind::Ident] {
                for t in templates(lang, kind, None) {
                    let text = fill(t, "Palm FM", Some(&s), lang);
                    assert!(!text.contains('{') && !text.contains('}'), "{text}");
                }
            }
        }
    }

    /// A song gets different lines, spread over the list, the same ones for
    /// the same number; another number gives others; a song without an
    /// artist gets only lines without one.
    #[test]
    fn the_choice_of_templates() {
        let s = song("Night Drive", Some("The Testers"));
        let ask = |seed, count, song| Ask { kind: Kind::Intro, lang: Lang::En, station: "Palm FM", song, daypart: None, count, seed };
        let a = Templates.write(&ask(7, 3, Some(&s)));
        assert_eq!(a.len(), 3);
        let mut ids: Vec<u32> = a.iter().map(|l| l.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 3, "three different lines");
        assert_eq!(a, Templates.write(&ask(7, 3, Some(&s))), "the same each time");
        assert_ne!(a, Templates.write(&ask(8, 3, Some(&s))), "another song, other lines");
        let lone = song("Night Drive", None);
        let b = Templates.write(&ask(3, 50, Some(&lone)));
        let usable = EN_INTRO.iter().filter(|t| !t.contains("{artist}")).count();
        assert_eq!(b.len(), usable);
        assert!(b.iter().all(|l| !EN_INTRO[l.id as usize].contains("{artist}")));
        assert!(Templates.write(&ask(1, 2, None)).is_empty(), "an intro needs a song");
        // All idents of a station, with its name in each.
        let idents = Templates.write(&Ask { kind: Kind::Ident, lang: Lang::De, station: "Palm FM", song: None, daypart: None, count: usize::MAX, seed: 0 });
        assert_eq!(idents.len(), DE_IDENT.len());
        assert!(idents.iter().all(|l| l.text.contains("Palm FM") && l.id >= 2000 && l.id < 3000));
        let night = Templates.write(&Ask { kind: Kind::Ident, lang: Lang::En, station: "X", song: None, daypart: Some(Daypart::Night), count: 2, seed: 0 });
        assert_eq!(night.len(), 2);
        assert!(night.iter().all(|l| (3300..3400).contains(&l.id)));
    }

    /// Each list is written to be spoken: short sentences (12 words at
    /// most), and over the list fillers, questions, exclamations and
    /// dashes; the dash is the en dash Piper pauses at, never a hyphen
    /// between spaces (which it runs over); no line twice; every ident
    /// names the station.
    #[test]
    fn the_lines_are_written_to_be_spoken() {
        let fillers = |lang| match lang {
            Lang::En => ["Alright", "So", "Okay"],
            Lang::De => ["So", "Na", "Also"],
        };
        let mut lists: Vec<(Lang, &[&str])> = Vec::new();
        for lang in Lang::ALL {
            for kind in [Kind::Intro, Kind::Back, Kind::Ident] {
                lists.push((lang, templates(lang, kind, None)));
            }
            for d in Daypart::ALL {
                lists.push((lang, templates(lang, Kind::Ident, Some(d))));
            }
        }
        for (lang, list) in &lists {
            for t in list.iter() {
                assert!(!t.contains(" - "), "{t}: a hyphen between spaces");
                for sentence in t.split(['.', '!', '?']) {
                    let words = sentence.split_whitespace().filter(|w| w.chars().any(char::is_alphanumeric)).count();
                    assert!(words <= 12, "{t}: {words} words in one sentence");
                }
                assert_eq!(list.iter().filter(|x| *x == t).count(), 1, "{t} twice");
            }
            let count = |f: &dyn Fn(&str) -> bool| list.iter().filter(|t| f(t)).count();
            if list.len() >= 20 {
                assert!(count(&|t| t.contains('?')) >= 3, "{lang:?}: questions in {list:?}");
                assert!(count(&|t| t.contains('!')) >= 5, "{lang:?}: exclamations in {list:?}");
                assert!(count(&|t| t.contains('–')) >= 3, "{lang:?}: dashes in {list:?}");
                assert!(count(&|t| fillers(*lang).iter().any(|f| t.starts_with(&format!("{f},")) || t.starts_with(&format!("{f} ")))) >= 3, "{lang:?}: fillers in {list:?}");
            }
            if list.iter().any(|t| t.contains("{station}")) && !list.iter().any(|t| t.contains("{title}")) {
                assert!(list.iter().all(|t| t.contains("{station}")), "every ident names the station");
            }
        }
    }

    #[test]
    fn lines_read_as_spoken() {
        let s = song("Salt & Pepper", Some("A & B"));
        assert_eq!(fill("Next up, {title} by {artist}.", "Palm FM", Some(&s), Lang::En), "Next up, Salt and Pepper by A and B.");
        assert_eq!(fill("Hier kommt {artist} mit {title}.", "X", Some(&s), Lang::De), "Hier kommt A und B mit Salt und Pepper.");
        assert_eq!(speakable("  too   many  spaces ", Lang::En), "too many spaces");
        let shout = song("Help!", Some("Band"));
        assert_eq!(fill("Next up: {title}.", "X", Some(&shout), Lang::En), "Next up: Help!");
        assert_eq!(fill("{title}, by {artist}.", "X", Some(&shout), Lang::En), "Help! by Band.");
        assert_eq!(fill("Ready? {title}...", "X", Some(&song("Wait", None)), Lang::En), "Ready? Wait...", "an ellipsis stays");
    }

    #[test]
    fn titles_are_cleaned_before_they_are_spoken() {
        let cases = [
            ("Let It Be - Remastered 2009", "Let It Be"),
            ("Let It Be (Remastered 2009)", "Let It Be"),
            ("Bohemian Rhapsody - 2011 Remaster", "Bohemian Rhapsody"),
            ("Song [Radio Edit]", "Song"),
            ("Song (feat. Somebody) [Live]", "Song"),
            ("Song feat. Somebody", "Song"),
            ("Song ft. Somebody Else", "Song"),
            ("Track - Extended Mix", "Track"),
            ("Song - Live at Wembley", "Song"),
            ("Up - Down", "Up - Down"),
            ("Teil 2", "Teil 2"),
            ("99 Luftballons", "99 Luftballons"),
            ("  Spaced   Out  ", "Spaced Out"),
            ("Sommer – Single Version", "Sommer"),
        ];
        for (raw, want) in cases {
            assert_eq!(clean_title(raw, false), want, "{raw}");
        }
        // A file's name: the track number and `_` go too.
        assert_eq!(clean_title("01 - First Song", true), "First Song");
        assert_eq!(clean_title("07. Night_Drive (Remastered)", true), "Night Drive");
        assert_eq!(clean_title("12 Another One", true), "Another One");
        assert_eq!(clean_title("99Luftballons", true), "99Luftballons");
        assert_eq!(clean_title("2", true), "2");
        assert_eq!(clean_artist("Main Artist feat. Guest"), "Main Artist");
        assert_eq!(clean_artist("One; Two"), "One & Two");
        assert_eq!(clean_artist("One / Two (US)"), "One & Two");
        let s = Song::from_tags(Some(" (Intro) "), Some("Band"), "03 - From The File");
        assert_eq!(s, song("From The File", Some("Band")), "an empty title after cleaning: the file's name");
        assert_eq!(Song::from_tags(None, None, "Plain").artist, None);
    }

    /// A line heard is not picked again while others are fresh; with all
    /// heard, the oldest comes back first.
    #[test]
    fn recent_lines_do_not_come_again_soon() {
        let mut rng = Rng::new(11);
        let mut recent = Recent::default();
        let ids: Vec<u32> = (0..16).collect();
        let mut last: VecDeque<u32> = VecDeque::new();
        for _ in 0..500 {
            let i = recent.pick(&mut rng, &ids).unwrap();
            assert!(!last.contains(&ids[i]), "{} again within {RECENT}", ids[i]);
            last.push_back(ids[i]);
            if last.len() > RECENT {
                last.pop_front();
            }
        }
        let mut r = Recent::default();
        for id in [5, 6, 7] {
            r.heard(id);
        }
        assert_eq!(r.pick(&mut rng, &[7, 6, 5]), Some(2), "all heard: the oldest (5)");
        assert_eq!(r.pick(&mut rng, &[]), None);
    }

    #[test]
    fn languages_and_times_of_day() {
        assert_eq!(Lang::from_tag("de-DE"), Some(Lang::De));
        assert_eq!(Lang::from_tag("en_US"), Some(Lang::En));
        assert_eq!(Lang::from_tag("fr"), None);
        assert_eq!(Daypart::of_hour(6), Daypart::Morning);
        assert_eq!(Daypart::of_hour(12), Daypart::Afternoon);
        assert_eq!(Daypart::of_hour(20), Daypart::Evening);
        assert_eq!(Daypart::of_hour(23), Daypart::Night);
        assert_eq!(Daypart::of_hour(3), Daypart::Night);
    }
}
