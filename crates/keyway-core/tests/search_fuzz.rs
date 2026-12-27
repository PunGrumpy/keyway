use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

use keyway_core::{Entry, Key, Picker, Recents, Resolution, load};

const SEED: u64 = 0x5EED_CA75;
const FLEETS: u64 = 5;
const SESSIONS_PER_FLEET: usize = 25;
const NOW: u64 = 1_800_000_000;

fn ok<T, E: std::fmt::Display>(result: Result<T, E>, what: &str) -> T {
    result.unwrap_or_else(|error| panic!("cannot {what}: {error}"))
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, end: usize) -> usize {
        ok(usize::try_from(self.next() % end as u64), "index")
    }

    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }
}

fn setting(name: &str, default: u64) -> u64 {
    let given = std::env::var(name).ok();
    given.map_or(default, |text| ok(text.parse(), name))
}

fn first_seed() -> u64 {
    setting("KEYWAY_TEST_SEED", SEED)
}

fn seeds(first: u64) -> impl Iterator<Item = u64> {
    (0..setting("KEYWAY_TEST_CASES", FLEETS)).map(move |number| first.wrapping_add(number))
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Spec {
    env: String,
    name: String,
    alias: Option<String>,
    what: String,
    address: String,
    user: Option<String>,
}

const ENVS: [(&str, &str); 6] = [
    ("PRODUCTION", "prod"),
    ("NEW STAGING", "newstg"),
    ("OLD STAGING", "oldstg"),
    ("LAB", "lab"),
    ("DEV", "dev"),
    ("DR SITE", "dr"),
];
const ROLES: [&str; 16] = [
    "db-primary",
    "db-replica",
    "db",
    "consul",
    "consul-ui",
    "web",
    "web-admin",
    "api",
    "bastion",
    "k8s-worker",
    "k8s-master",
    "gitlab-runner",
    "haproxy",
    "kafka",
    "redis",
    "monitoring",
];
const BARE: [&str; 12] = [
    "web", "db", "prod", "stg", "bastion", "list", "ls", "doctor", "inspect", "help", "pick",
    "10g-lab",
];
const WHATS: [&str; 14] = [
    "",
    "",
    "",
    "",
    "jump host",
    "build box",
    "Postgres primary",
    "consul server 1 — mgmt",
    "consul web UI tunnel",
    "ฐานข้อมูลหลัก",
    "เซิร์ฟเวอร์ทดสอบ api",
    "เครื่องสำรอง — standby",
    "public API",
    "rack 01a",
];
const USERS: [&str; 4] = ["ubuntu", "root", "postgres", "deploy"];

fn fleet(rng: &mut Rng) -> Vec<Spec> {
    let size = match rng.below(4) {
        0 => 5 + rng.below(10),
        1 => 15 + rng.below(45),
        2 => 60 + rng.below(140),
        _ => 200 + rng.below(301),
    };
    let mut taken = BTreeSet::new();
    let mut specs: Vec<Spec> = Vec::new();
    while specs.len() < size {
        let (env, prefix) = *rng.pick(&ENVS);
        let name = if rng.one_in(12) {
            (*rng.pick(&BARE)).to_owned()
        } else {
            let role = *rng.pick(&ROLES);
            let number = 1 + rng.below(24);
            let tail = match rng.below(6) {
                0 => String::new(),
                1 | 2 => number.to_string(),
                3 => format!("-{number}"),
                4 => format!("-{number:02}"),
                _ => format!("-{number:02}{}", rng.pick(&["a", "b"])),
            };
            match rng.below(8) {
                0 => format!("{role}{tail}-{prefix}"),
                1 => format!("{role}{tail}.{prefix}.example"),
                2 => format!("{number:02}a-{prefix}-{role}"),
                _ => format!("{prefix}-{role}{tail}"),
            }
        };
        if !taken.insert(name.clone()) {
            continue;
        }
        let alias = (rng.one_in(6))
            .then(|| format!("{}.{prefix}", rng.pick(&ROLES)))
            .filter(|alias| taken.insert(alias.clone()));
        specs.push(Spec {
            env: env.to_owned(),
            name,
            alias,
            what: (*rng.pick(&WHATS)).to_owned(),
            address: format!(
                "10.{}.{}.{}",
                rng.below(3) + 11,
                rng.below(4),
                1 + rng.below(250)
            ),
            user: rng.one_in(3).then(|| (*rng.pick(&USERS)).to_owned()),
        });
    }
    specs.sort_by_key(|spec| ENVS.iter().position(|(env, _)| *env == spec.env));
    specs
}

fn entries(specs: &[Spec]) -> Vec<Entry> {
    static HOMES: AtomicUsize = AtomicUsize::new(0);
    let home: PathBuf = std::env::temp_dir().join(format!(
        "keyway-search-{}-{}",
        std::process::id(),
        HOMES.fetch_add(1, Ordering::Relaxed)
    ));
    let included = home.join(".ssh/config.d");
    ok(fs::create_dir_all(&included), "make the home");
    ok(
        fs::write(home.join(".ssh/config"), "Include config.d/*.conf\n"),
        "write the config",
    );
    for (at, block) in specs.chunk_by(|a, b| a.env == b.env).enumerate() {
        let mut text = format!("# {}\n", block[0].env);
        for spec in block {
            text.push('\n');
            if !spec.what.is_empty() {
                text += &format!("# {}\n", spec.what);
            }
            let alias = spec.alias.as_deref().unwrap_or_default();
            text += &format!("Host {} {alias}\n", spec.name);
            if !spec.address.is_empty() {
                text += &format!("  HostName {}\n", spec.address);
            }
            if let Some(user) = &spec.user {
                text += &format!("  User {user}\n");
            }
        }
        ok(
            fs::write(included.join(format!("{at:02}.conf")), text),
            "write a file",
        );
    }
    let loaded = load(&home);
    ok(fs::remove_dir_all(&home), "remove the home");
    let entries = ok(loaded, "read the config").entries;
    let read = entries
        .iter()
        .map(|e| (e.env.as_str(), e.host.as_str(), e.what.as_str()));
    let written = specs
        .iter()
        .map(|s| (s.env.as_str(), s.name.as_str(), s.what.as_str()));
    assert!(read.eq(written), "the generator and the reader disagree");
    entries
}

fn recents(uses: &[(String, u64)]) -> Recents {
    let at = |ago: u64| UNIX_EPOCH + Duration::from_secs(NOW - ago);
    Recents::of(
        uses.iter().map(|(name, ago)| (name.as_str(), at(*ago))),
        at(0),
    )
}

fn names(picker: &Picker) -> Vec<String> {
    let listing = picker.listing();
    listing.iter().map(|e| e.host.to_string()).collect()
}

fn selected(picker: &Picker) -> Option<&str> {
    picker.selected().map(|host| host.as_str())
}

fn type_text(picker: &mut Picker, text: &str) {
    for c in text.chars() {
        assert_eq!(picker.handle(Key::Char(c)), None);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum How {
    Inside,
    Start,
    End,
    Whole,
    WordStarts,
}

struct Term {
    negative: bool,
    plain: bool,
    how: How,
    text: String,
}

fn terms(query: &str) -> Vec<Term> {
    let token = |token: &str| {
        let (negative, rest) = match token.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, token),
        };
        let mut how = How::Inside;
        let mut plain = !negative;
        let mut rest = rest;
        if let Some(text) = rest.strip_prefix('^') {
            (how, plain, rest) = (How::Start, false, text);
        } else if let Some(text) = rest.strip_prefix('\'') {
            (plain, rest) = (false, text);
        }
        if let Some(text) = rest.strip_suffix('$') {
            how = if token.contains(['^', '\'']) {
                How::Whole
            } else {
                How::End
            };
            (plain, rest) = (false, text);
        }
        Term {
            negative,
            plain,
            how,
            text: rest.to_owned(),
        }
    };
    query
        .split(' ')
        .map(|word| match word.rsplit_once('@') {
            Some((user, host)) if !user.is_empty() && !host.is_empty() => {
                let not = if user.starts_with('!') { "!" } else { "" };
                token(&format!("{not}{host}"))
            }
            _ => token(word),
        })
        .filter(|term| !term.text.is_empty())
        .collect()
}

fn found(how: How, text: &str, field: &str) -> bool {
    let field = if text.chars().any(char::is_uppercase) {
        field.to_owned()
    } else {
        field.to_lowercase()
    };
    match how {
        How::Inside => field.contains(text),
        How::Start => field.starts_with(text),
        How::End => field.ends_with(text),
        How::Whole => field == text,
        How::WordStarts => {
            let field: Vec<char> = field.chars().collect();
            let text: Vec<char> = text.chars().collect();
            word_starts(&text, &field, None)
        }
    }
}

fn word_starts(text: &[char], field: &[char], last: Option<usize>) -> bool {
    let Some((first, rest)) = text.split_first() else {
        return true;
    };
    (last.map_or(0, |last| last + 1)..field.len()).any(|at| {
        let starts = at == 0
            || !field[at - 1].is_alphanumeric()
            || (field[at].is_numeric() && !field[at - 1].is_numeric());
        let follows = last.is_some_and(|last| last + 1 == at);
        field[at] == *first && (starts || follows) && word_starts(rest, field, Some(at))
    })
}

fn expected(specs: &[Spec], query: &str) -> BTreeSet<String> {
    let shown = |s: &Spec| {
        let mut fields = vec![s.env.clone(), s.name.clone(), s.what.clone()];
        fields.extend(s.alias.clone());
        fields
    };
    let written = |s: &Spec| {
        let mut fields = vec![s.address.clone()];
        fields.extend(s.user.clone());
        fields
    };
    let in_any =
        |how: How, text: &str, fields: &[String]| fields.iter().any(|f| found(how, text, f));
    let mut left = vec![true; specs.len()];
    for term in terms(query) {
        let hit: Vec<bool> = {
            let by_name: Vec<bool> = specs
                .iter()
                .map(|s| in_any(term.how, &term.text, &shown(s)))
                .collect();
            let by_address: Vec<bool> = specs
                .iter()
                .map(|s| in_any(term.how, &term.text, &written(s)))
                .collect();
            if by_name.contains(&true) {
                by_name
            } else if by_address.contains(&true) || !term.plain {
                by_address
            } else {
                specs
                    .iter()
                    .map(|s| in_any(How::WordStarts, &term.text, &shown(s)))
                    .collect()
            }
        };
        for (left, hit) in left.iter_mut().zip(hit) {
            *left &= hit != term.negative;
        }
    }
    let named = |s: &Spec| s.name == query || s.alias.as_deref() == Some(query);
    let listed = specs.iter().zip(left);
    listed
        .filter(|(spec, left)| *left || named(spec))
        .map(|(spec, _)| spec.name.clone())
        .collect()
}

type Check = fn(&[Spec], &[Entry], &str) -> Option<String>;

fn finds_what_the_docs_say(specs: &[Spec], entries: &[Entry], query: &str) -> Option<String> {
    let picker = Picker::new(entries.to_vec(), query, &Recents::none());
    let got: BTreeSet<String> = names(&picker).into_iter().collect();
    let want = expected(specs, query);
    let lost: Vec<_> = want.difference(&got).collect();
    let extra: Vec<_> = got.difference(&want).collect();
    (got != want).then(|| format!("not listed: {lost:?}, listed: {extra:?}"))
}

fn every_way_in_agrees(specs: &[Spec], entries: &[Entry], query: &str) -> Option<String> {
    let used: Vec<_> = specs
        .iter()
        .filter(|s| s.name != query)
        .zip(1..)
        .map(|(s, ago)| (s.name.clone(), ago))
        .collect();
    for uses in [&[][..], &used[..]] {
        let history = recents(uses);
        let given = Picker::new(entries.to_vec(), query, &history);
        let mut typed = Picker::new(entries.to_vec(), "", &history);
        type_text(&mut typed, query);
        let mut pasted = Picker::new(entries.to_vec(), "", &history);
        pasted.paste(query);
        if typed.query() == query && names(&typed) != names(&given) {
            return Some("typed and given as an argument list different hosts".to_owned());
        }
        if pasted.query() == query && names(&pasted) != names(&given) {
            return Some("pasted and given as an argument list different hosts".to_owned());
        }
        if let Resolution::One(entry) | Resolution::Loose(entry) = given.resolve()
            && selected(&given) != Some(entry.host.as_str())
        {
            return Some(format!(
                "keyway connects to {}, Enter in the picker to {:?}",
                entry.host,
                selected(&given)
            ));
        }
    }
    None
}

fn config_order_only_breaks_ties(specs: &[Spec], entries: &[Entry], query: &str) -> Option<String> {
    let forward = entries.to_vec();
    let mut backward = forward.clone();
    backward.reverse();
    let one = names(&Picker::new(forward.clone(), query, &Recents::none()));
    let again = names(&Picker::new(forward, query, &Recents::none()));
    let two = names(&Picker::new(backward, query, &Recents::none()));
    if one != again {
        return Some("two runs differ".to_owned());
    }
    let place = |list: &[String], name: &str| list.iter().position(|n| n == name);
    let config = |name: &str| specs.iter().position(|s| s.name == name);
    for (at, a) in one.iter().enumerate() {
        let Some(a_two) = place(&two, a) else {
            return Some(format!("{a} is listed only in one order of the config"));
        };
        for b in &one[at + 1..] {
            if place(&two, b) < Some(a_two) && config(a) > config(b) {
                return Some(format!("{a} and {b} swap for no reason"));
            }
        }
    }
    (one.len() != two.len()).then(|| "the config order changes what matches".to_owned())
}

fn history_only_breaks_ties(specs: &[Spec], entries: &[Entry], query: &str) -> Option<String> {
    let used: Vec<_> = specs
        .iter()
        .step_by(3)
        .zip(1..)
        .map(|(s, n)| (s.name.clone(), n * 7919 % 100_000))
        .collect();
    let without = names(&Picker::new(entries.to_vec(), query, &Recents::none()));
    let with = names(&Picker::new(entries.to_vec(), query, &recents(&used)));
    let ago = |name: &str| {
        let used = used.iter().find(|(used, _)| used == name);
        used.map_or(u64::MAX, |(_, ago)| *ago)
    };
    let place = |name: &str| with.iter().position(|n| n == name);
    for (at, a) in without.iter().enumerate() {
        for b in &without[at + 1..] {
            if place(b) < place(a) && ago(b) >= ago(a) {
                return Some(format!("{b} passed {a} without a later use"));
            }
        }
    }
    if query.chars().all(|c| c.is_ascii_lowercase()) && !query.is_empty() {
        let fields = |name: &str| {
            let spec = specs.iter().find(|s| s.name == name);
            let spec = spec.map(|s| [Some(&s.env), Some(&s.name), Some(&s.what), s.alias.as_ref()]);
            let fields = spec.into_iter().flatten().flatten();
            fields.map(|field| field.to_lowercase()).collect::<Vec<_>>()
        };
        let starts = |name: &str| fields(name).iter().any(|f| f.starts_with(query));
        let buried = |name: &str| {
            fields(name).iter().all(|field| {
                let mut at = field.match_indices(query);
                at.all(|(at, _)| field[..at].ends_with(char::is_alphanumeric))
            })
        };
        let first_buried = with.iter().position(|name| buried(name));
        let last_start = with.iter().rposition(|name| starts(name));
        if let (Some(buried), Some(start)) = (first_buried, last_start)
            && buried < start
            && with[buried] != query
        {
            return Some(format!("{} is above {}", with[buried], with[start]));
        }
    }
    let sorted = |list: &[String]| list.iter().cloned().collect::<BTreeSet<_>>();
    (sorted(&with) != sorted(&without)).then(|| "history changed what matches".to_owned())
}

const CHECKS: [(&str, Check); 4] = [
    ("finds what the docs say", finds_what_the_docs_say),
    ("every way in agrees", every_way_in_agrees),
    (
        "config order only breaks ties",
        config_order_only_breaks_ties,
    ),
    ("history only breaks ties", history_only_breaks_ties),
];

fn shrink(specs: &[Spec], query: &str, check: Check) -> (Vec<Spec>, String) {
    let mut specs = specs.to_vec();
    let mut query = query.to_owned();
    let mut step = specs.len().div_ceil(2);
    while step > 0 {
        let mut at = 0;
        while at < specs.len() {
            let mut fewer = specs.clone();
            fewer.drain(at..(at + step).min(specs.len()));
            if !fewer.is_empty() && check(&fewer, &entries(&fewer), &query).is_some() {
                specs = fewer;
            } else {
                at += step;
            }
        }
        step /= 2;
    }
    let left = entries(&specs);
    loop {
        let shorter = (0..query.chars().count())
            .map(|drop| {
                let kept = query.chars().enumerate().filter(|(at, _)| *at != drop);
                kept.map(|(_, c)| c).collect::<String>()
            })
            .find(|shorter| check(&specs, &left, shorter).is_some());
        match shorter {
            Some(shorter) => query = shorter,
            None => return (specs, query),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Plan {
    Prefix,
    ExactPrefixOfOthers,
    Initials,
    Swap,
    Drop,
    Double,
    ThaiLayout,
    WordsReversed,
    AddressTail,
    Address,
    UserAtHost,
    UserAtAddress,
    EnvOnly,
    What,
    Operator,
    PastedSsh,
    EnterEarly,
    CommandWord,
}

const PLANS: [Plan; 18] = [
    Plan::Prefix,
    Plan::ExactPrefixOfOthers,
    Plan::Initials,
    Plan::Swap,
    Plan::Drop,
    Plan::Double,
    Plan::ThaiLayout,
    Plan::WordsReversed,
    Plan::AddressTail,
    Plan::Address,
    Plan::UserAtHost,
    Plan::UserAtAddress,
    Plan::EnvOnly,
    Plan::What,
    Plan::Operator,
    Plan::PastedSsh,
    Plan::EnterEarly,
    Plan::CommandWord,
];

const COMMAND_WORDS: [&str; 6] = ["pick", "list", "ls", "inspect", "doctor", "help"];

fn plan(rng: &mut Rng, specs: &[Spec], plan: Plan) -> (usize, String) {
    let any = rng.below(specs.len());
    let first = |wanted: &dyn Fn(&Spec) -> bool| specs.iter().position(wanted).unwrap_or(any);
    let target = match plan {
        Plan::ExactPrefixOfOthers => first(&|s| {
            let longer = |o: &&Spec| o.name != s.name && o.name.starts_with(&s.name);
            specs.iter().filter(longer).count() > 0
        }),
        Plan::CommandWord => first(&|s| COMMAND_WORDS.contains(&s.name.as_str())),
        Plan::What => first(&|s| !s.what.is_empty()),
        _ => any,
    };
    let spec = &specs[target];
    let letters: Vec<char> = spec.name.chars().collect();
    let at = rng.below(letters.len() - 1);
    let text = |letters: &[char]| letters.iter().collect::<String>();
    let segments: Vec<&str> = spec.name.split(['-', '.']).collect();
    let query = match plan {
        Plan::Prefix | Plan::ExactPrefixOfOthers | Plan::CommandWord => spec.name.clone(),
        Plan::Initials => {
            let initial = |segment: &&str| {
                let digits = segment.trim_start_matches(|c: char| !c.is_ascii_digit());
                let letter = segment.chars().next().filter(|c| !c.is_ascii_digit());
                letter.into_iter().collect::<String>() + digits
            };
            segments.iter().map(initial).collect()
        }
        Plan::Swap => {
            let mut letters = letters;
            letters.swap(at, at + 1);
            text(&letters)
        }
        Plan::Drop => {
            let mut letters = letters;
            letters.remove(at);
            text(&letters)
        }
        Plan::Double => {
            let mut letters = letters;
            letters.insert(at, letters[at]);
            text(&letters)
        }
        Plan::ThaiLayout => {
            let latin = "abcdefghijklmnopqrstuvwxyz";
            let thai: Vec<char> = "ฟิแกำดเ้รื่าสททยๆพหะีอไปัผ".chars().collect();
            let key = |c: char| latin.find(c).and_then(|at| thai.get(at)).copied();
            letters.iter().map(|&c| key(c).unwrap_or(c)).collect()
        }
        Plan::WordsReversed => {
            let mut words = segments;
            words.reverse();
            words.join(" ")
        }
        Plan::AddressTail => spec
            .address
            .splitn(3, '.')
            .last()
            .unwrap_or_default()
            .to_owned(),
        Plan::Address => spec.address.clone(),
        Plan::UserAtHost => format!("ubuntu@{}", spec.name),
        Plan::UserAtAddress => format!("root@{}", spec.address),
        Plan::EnvOnly => spec.env.to_lowercase(),
        Plan::What => {
            let last = spec.what.split(' ').next_back();
            last.filter(|word| !word.is_empty())
                .unwrap_or(&spec.name)
                .to_owned()
        }
        Plan::Operator => match rng.below(4) {
            0 => format!("^{}", spec.name),
            1 => format!("{}$", spec.name),
            2 => format!("'{}", spec.name),
            _ => format!("!{}", spec.name),
        },
        Plan::PastedSsh => format!("ssh {} -p 22", spec.name),
        Plan::EnterEarly => text(&letters[..=at]),
    };
    (target, query)
}

#[derive(Default)]
struct Tally {
    sessions: usize,
    keys: Vec<usize>,
    ranks: Vec<usize>,
    lost: usize,
    enter_wrong: usize,
    direct_wrong: usize,
}

fn median(values: &mut [usize]) -> usize {
    values.sort_unstable();
    values.get(values.len() / 2).copied().unwrap_or_default()
}

#[test]
fn lazy_users_get_what_the_docs_promise() {
    let mut tallies: Vec<(Plan, Tally)> = PLANS.map(|plan| (plan, Tally::default())).into();
    let mut failures = CHECKS.map(|_| (0, String::new()));
    let mut session = 0;
    for seed in seeds(first_seed()) {
        let mut rng = Rng(seed);
        let specs = fleet(&mut rng);
        let entries = entries(&specs);
        let uses: Vec<_> = (0..rng.below(12))
            .map(|_| (rng.pick(&specs).name.clone(), rng.next() % 1_000_000))
            .collect();
        for _ in 0..SESSIONS_PER_FLEET {
            let (kind, tally) = &mut tallies[session % PLANS.len()];
            session += 1;
            let (target, query) = plan(&mut rng, &specs, *kind);
            let target = specs[target].name.as_str();
            for ((name, check), (broken, first)) in CHECKS.iter().zip(&mut failures) {
                if check(&specs, &entries, &query).is_none() {
                    continue;
                }
                *broken += 1;
                if first.is_empty() {
                    let (specs, query) = shrink(&specs, &query, *check);
                    let why = check(&specs, &self::entries(&specs), &query).unwrap_or_default();
                    *first = format!("seed {seed:#x}, {name}: {query:?} on {specs:#?}: {why}");
                }
            }

            tally.sessions += 1;
            let mut picker = Picker::new(entries.clone(), "", &recents(&uses));
            let mut keys = None;
            for (typed, c) in query.chars().enumerate() {
                type_text(&mut picker, c.encode_utf8(&mut [0; 4]));
                if keys.is_none() && selected(&picker) == Some(target) {
                    keys = Some(typed + 2);
                }
            }
            let list = names(&picker);
            let rank = list.iter().position(|name| name == target);
            match (keys, rank) {
                (Some(keys), _) => tally.keys.push(keys),
                (None, Some(rank)) => {
                    let moves = rank.min(list.len() - rank);
                    tally.keys.push(query.chars().count() + moves + 1);
                }
                (None, None) => {}
            }
            match rank {
                Some(rank) => tally.ranks.push(rank + 1),
                None => tally.lost += 1,
            }
            tally.enter_wrong += usize::from(selected(&picker).is_some_and(|on| on != target));
            let given = Picker::new(entries.clone(), &query, &recents(&uses));
            if let Resolution::One(entry) | Resolution::Loose(entry) = given.resolve() {
                tally.direct_wrong += usize::from(entry.host.as_str() != target);
            }
        }
    }
    println!(
        "{:<20} {:>8} {:>5} {:>9} {:>9} {:>5} {:>12} {:>13}",
        "plan", "sessions", "keys", "rank p50", "rank max", "lost", "enter wrong", "direct wrong"
    );
    for (kind, tally) in &mut tallies {
        println!(
            "{:<20} {:>8} {:>5} {:>9} {:>9} {:>5} {:>12} {:>13}",
            format!("{kind:?}"),
            tally.sessions,
            median(&mut tally.keys),
            median(&mut tally.ranks),
            tally.ranks.iter().max().unwrap_or(&0),
            tally.lost,
            tally.enter_wrong,
            tally.direct_wrong
        );
    }
    for (broken, first) in failures {
        assert_eq!(
            broken, 0,
            "{broken} of {session} sessions, the first: {first}"
        );
    }
}

#[test]
fn any_pieces_of_any_fields_find_what_the_docs_say() {
    let (mut asked, mut matched) = (0, 0);
    for seed in seeds(!first_seed()) {
        let mut rng = Rng(seed);
        let mut specs = fleet(&mut rng);
        specs.truncate(60);
        let entries = entries(&specs);
        for _ in 0..40 {
            let words: Vec<String> = (0..=rng.below(3))
                .map(|_| {
                    let spec = rng.pick(&specs);
                    let user = spec.user.as_deref().unwrap_or_default();
                    let alias = spec.alias.as_deref().unwrap_or_default();
                    let fields = [
                        &spec.env,
                        &spec.name,
                        &spec.what,
                        &spec.address,
                        user,
                        alias,
                    ];
                    let field = *rng.pick(&fields);
                    let words: Vec<&str> = field.split(' ').collect();
                    let word: Vec<char> = rng.pick(&words).chars().collect();
                    let from = rng.below(word.len() + 1);
                    let to = from + rng.below(word.len() - from + 1);
                    let mut piece: String = word[from..to].iter().collect();
                    if rng.one_in(3) {
                        piece = piece.to_lowercase();
                    }
                    let before = *rng.pick(&["", "", "", "", "^", "'", "!", "!^"]);
                    let after = *rng.pick(&["", "", "", "", "$"]);
                    format!("{before}{piece}{after}")
                })
                .collect();
            let query = words.join(" ");
            asked += 1;
            matched += usize::from(!expected(&specs, &query).is_empty());
            for (name, check) in CHECKS {
                if check(&specs, &entries, &query).is_some() {
                    let (specs, query) = shrink(&specs, &query, check);
                    let why = check(&specs, &self::entries(&specs), &query).unwrap_or_default();
                    panic!("seed {seed:#x}, {name}: {query:?} on {specs:#?}: {why}");
                }
            }
        }
    }
    assert!(
        matched * 4 > asked,
        "only {matched} of {asked} queries matched a host"
    );
}

#[test]
fn a_whole_name_always_wins_and_no_letter_of_it_drops_the_host() {
    for seed in seeds(first_seed()) {
        let mut rng = Rng(seed);
        let specs = fleet(&mut rng);
        let entries = entries(&specs);
        for _ in 0..20 {
            let spec = rng.pick(&specs);
            let used: Vec<_> = specs
                .iter()
                .filter(|other| other.name != spec.name)
                .map(|other| (other.name.clone(), 60))
                .collect();
            let history = recents(&used);
            for name in std::iter::once(&spec.name).chain(&spec.alias) {
                let mut picker = Picker::new(entries.clone(), "", &history);
                for c in name.chars() {
                    type_text(&mut picker, c.encode_utf8(&mut [0; 4]));
                    assert!(
                        names(&picker).contains(&spec.name),
                        "seed {seed:#x}: {:?} drops {}",
                        picker.query(),
                        spec.name
                    );
                }
                assert_eq!(
                    selected(&picker),
                    Some(spec.name.as_str()),
                    "seed {seed:#x}: {name:?} in the picker"
                );
                assert!(
                    matches!(picker.resolve(), Resolution::One(entry) if entry.host.as_str() == spec.name),
                    "seed {seed:#x}: {name:?} as an argument"
                );
            }
        }
    }
}

mod regressions {
    use test_case::test_case;

    use super::*;

    fn spec(env: &str, name: &str, what: &str) -> Spec {
        Spec {
            env: env.to_owned(),
            name: name.to_owned(),
            what: what.to_owned(),
            ..Spec::default()
        }
    }

    fn list(specs: &[Spec], query: &str) -> String {
        let picker = Picker::new(entries(specs), query, &Recents::none());
        names(&picker).join(" ")
    }

    fn sorted(specs: &[Spec], query: &str) -> String {
        let listed = list(specs, query);
        let mut found: Vec<&str> = listed.split(' ').collect();
        found.sort_unstable();
        found.join(" ")
    }

    #[test_case("newstg-db" => "newstg-db newstg-db16"; "a name")]
    #[test_case("deploy@newstg-db" => "newstg-db newstg-db16"; "user at a name")]
    #[test_case("db.new" => "newstg-db newstg-db16"; "an alias")]
    #[test_case("newstg-db " => "newstg-db newstg-db16"; "a name and a space")]
    fn enter_on_a_whole_name_takes_that_host_not_a_longer_one_used_last(query: &str) -> String {
        let specs = [
            Spec {
                alias: Some("db.new.example".to_owned()),
                ..spec("LAB", "newstg-db16", "")
            },
            Spec {
                alias: Some("db.new".to_owned()),
                ..spec("LAB", "newstg-db", "a longer row than the other")
            },
        ];
        let history = recents(&[("newstg-db16".to_owned(), 60)]);
        let mut picker = Picker::new(entries(&specs), "", &history);
        type_text(&mut picker, query);
        names(&picker).join(" ")
    }

    #[test]
    fn a_name_written_with_an_operator_is_under_enter_too() {
        let specs = [spec("LAB", "web-2", ""), spec("LAB", "^web", "")];
        assert_eq!(list(&specs, "^web"), "^web web-2");
    }

    #[test]
    fn an_alias_two_hosts_share_puts_neither_first() {
        let shared = |name| Spec {
            alias: Some("db".to_owned()),
            ..spec("LAB", name, "")
        };
        let specs = [shared("x-first"), shared("x-second")];
        let history = recents(&[("x-second".to_owned(), 60)]);
        let picker = Picker::new(entries(&specs), "db", &history);
        assert_eq!(names(&picker), ["x-second", "x-first"]);
    }

    #[test_case("18a" => "18a-lab prod-db-18a rack"; "at the end of a name and of a WHAT")]
    #[test_case("18A" => "rack"; "a capital still counts")]
    #[test_case("db !18a" => "db-2"; "excluded")]
    fn a_word_that_starts_with_digits_is_found_at_the_end_of_a_field(query: &str) -> String {
        let specs = [
            spec("LAB", "prod-db-18a", ""),
            spec("LAB", "18a-lab", ""),
            spec("LAB", "db-2", ""),
            spec("LAB", "rack", "row 18A"),
        ];
        sorted(&specs, query)
    }

    #[test_case("standby" => "dr-db standby-1"; "found")]
    #[test_case("!standby" => "other"; "excluded")]
    #[test_case("'หลัก" => "other"; "a thai word")]
    fn a_word_at_the_end_of_a_what_that_is_not_ascii(query: &str) -> String {
        let specs = [
            spec("LAB", "dr-db", "เครื่องสำรอง standby"),
            spec("LAB", "standby-1", ""),
            spec("LAB", "other", "ฐานข้อมูลหลัก"),
        ];
        sorted(&specs, query)
    }

    #[test]
    fn a_word_two_hosts_have_does_not_connect_to_the_one_that_has_it_in_ascii() {
        let specs = [
            spec("LAB", "dr-db", "เครื่องสำรอง standby"),
            spec("LAB", "standby-1", ""),
        ];
        let picker = Picker::new(entries(&specs), "standby", &Recents::none());
        let settled = picker.resolve();
        assert!(matches!(settled, Resolution::Many(2)), "{settled:?}");
    }

    #[test_case("pc1" => "prod-consul1 prod-consul12"; "the number of a name")]
    #[test_case("pc12" => "prod-consul12"; "a whole number")]
    #[test_case("pc2" => ""; "a digit inside a number starts no word")]
    #[test_case("p1" => "prod-10g-lab prod-consul1 prod-consul12"; "a letter skipped before the digit")]
    #[test_case("pg" => ""; "a letter after a digit starts no word")]
    fn a_digit_after_a_letter_starts_a_word(query: &str) -> String {
        let specs = [
            spec("LAB", "prod-consul12", ""),
            spec("LAB", "prod-consul1", ""),
            spec("LAB", "prod-10g-lab", ""),
        ];
        sorted(&specs, query)
    }

    #[test_case("pc1", "prod-consul12-1"; "a digit inside a word is nearer than the one that starts it")]
    #[test_case("pw1", "prod-worker101-1"; "the nearest digit is inside the number")]
    #[test_case("pw1", "PROD-Worker101-1"; "capitals in the name")]
    #[test_case("pe1", "prod-écho101-1"; "an accent in the name")]
    fn initials_find_a_host_whose_nearest_letters_start_no_word(query: &str, host: &str) {
        let specs = [spec("LAB", host, ""), spec("LAB", "other", "")];
        assert_eq!(list(&specs, query), host);
    }
}
