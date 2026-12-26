//! Language tags (BCP 47, UTS 35) and `Intl.Locale`.
use super::*;
use std::collections::HashMap;

#[derive(Clone, Default, Debug)]
pub(super) struct Tag {
    pub language: String,
    pub script: String,
    pub region: String,
    pub variants: Vec<String>,
    /// Attributes and keywords of the `u` extension.
    attributes: Vec<String>,
    pub keywords: Vec<(String, String)>,
    /// Other extensions in their order, as they are.
    rest: Vec<String>,
}

/// What is usual somewhere: calendars, the clock, the first day of a week and the weekend.
type Usual = (&'static str, &'static str, u8, &'static str);

/// The tables of `tags.txt`.
#[derive(Default)]
struct Tables {
    languages: HashMap<&'static str, &'static str>,
    regions: HashMap<&'static str, &'static str>,
    parts: HashMap<&'static str, &'static str>,
    zone_keys: HashMap<&'static str, &'static str>,
    /// Script and region of a language, of one in a script or in a region,
    /// and the whole tag for a script or region alone.
    likely: HashMap<String, (&'static str, &'static str, &'static str)>,
    usual: HashMap<&'static str, Usual>,
    zones: HashMap<&'static str, Vec<&'static str>>,
}

fn tables() -> &'static Tables {
    static TABLES: std::sync::OnceLock<Tables> = std::sync::OnceLock::new();
    TABLES.get_or_init(|| {
        let mut t = Tables::default();
        let three = |s: &'static str| {
            let mut p = s.split('-');
            (p.next().unwrap_or(""), p.next().unwrap_or(""), p.next().unwrap_or(""))
        };
        for line in include_str!("tags.txt").lines().filter(|l| !l.starts_with('#')) {
            let mut w = line.split_ascii_whitespace();
            let kind = w.next().unwrap_or("");
            match kind {
                "language" => t.languages.extend(w.filter_map(|p| p.split_once('='))),
                "region" => t.regions.extend(w.filter_map(|p| p.split_once('='))),
                "part" => t.parts.extend(w.filter_map(|p| p.split_once('='))),
                "zone" => t.zone_keys.extend(w.filter_map(|p| p.split_once('='))),
                "likely" => {
                    let (script, region, _) = three(w.next().unwrap_or(""));
                    t.likely.extend(w.map(|l| (l.to_string(), (l, script, region))));
                }
                "script" => t.likely.extend(w.map(|p| (format!("und-{}", three(p).1), three(p)))),
                "area" => t.likely.extend(w.map(|p| (format!("und-{}", three(p).2), three(p)))),
                "pair" => {
                    for p in w {
                        let (l, s, r) = three(p.trim_start_matches('/'));
                        t.likely.insert(format!("{l}-{}", if p.starts_with('/') { s } else { r }), (l, s, r));
                    }
                }
                "usual" => {
                    let mut next = || w.next().unwrap_or("");
                    let u = (next(), next(), next().parse().unwrap_or(1), next());
                    t.usual.extend(w.map(|r| (r, u)));
                }
                "zones" => {
                    let region = w.next().unwrap_or("");
                    t.zones.insert(region, w.collect());
                }
                _ => {}
            }
        }
        t
    })
}

/// What became of the regions that were split up.
fn heirs(region: &str) -> &'static str {
    match region {
        "SU" | "810" | "172" => "RU AM AZ BY EE GE KZ KG LV LT MD TJ TM UA UZ",
        "YU" | "CS" | "891" => "RS ME",
        "890" => "RS ME SI HR MK BA",
        "AN" | "530" | "532" => "CW SX BQ",
        "NT" | "536" => "SA IQ",
        "PC" | "582" => "FM MH MP PW",
        "FQ" => "AQ TF",
        "200" => "CZ SK",
        _ => "",
    }
}

fn is(s: &str, n: std::ops::RangeInclusive<usize>, f: fn(&u8) -> bool) -> bool {
    n.contains(&s.len()) && s.bytes().all(|b| f(&b))
}
fn alpha(s: &str, n: std::ops::RangeInclusive<usize>) -> bool {
    is(s, n, u8::is_ascii_alphabetic)
}
fn alnum(s: &str, n: std::ops::RangeInclusive<usize>) -> bool {
    is(s, n, u8::is_ascii_alphanumeric)
}
fn is_region(s: &str) -> bool {
    alpha(s, 2..=2) || is(s, 3..=3, u8::is_ascii_digit)
}
fn is_variant(s: &str) -> bool {
    alnum(s, 5..=8) || alnum(s, 4..=4) && s.as_bytes()[0].is_ascii_digit()
}
fn titled(s: &str) -> String {
    s[..1].to_ascii_uppercase() + &s[1..].to_ascii_lowercase()
}

/// The usual form of a value of the `u` extension.
fn keyword_value(k: &str, v: &str) -> String {
    let t = tables();
    match (k, v) {
        (_, "true" | "yes") => "",
        ("ca", "islamicc") => "islamic-civil",
        ("ca", "ethiopic-amete-alem") => "ethioaa",
        ("ks", "primary") => "level1",
        ("ks", "tertiary") => "level3",
        ("ms", "imperial") => "uksystem",
        ("rg" | "sd", v) => t.parts.get(v).copied().unwrap_or(v),
        ("tz", v) => t.zone_keys.get(v).copied().unwrap_or(v),
        (_, v) => v,
    }
    .to_string()
}

impl Tag {
    /// Checks and normalises a language tag.
    pub fn parse(s: &str) -> Option<Tag> {
        let all: Vec<String> = s.split('-').map(str::to_ascii_lowercase).collect();
        let mut i = 0;
        let mut t = Tag::name(&all, &mut i)?;
        let mut seen: Vec<&str> = Vec::new();
        while let Some(s) = all.get(i) {
            if !alnum(s, 1..=1) || seen.contains(&s.as_str()) {
                return None;
            }
            seen.push(s);
            i += 1;
            let from = i;
            let end = |i: usize| all[i..].iter().position(|p| p.len() == 1 || p.is_empty() || p.len() > 8).map_or(all.len(), |n| i + n);
            match s.as_str() {
                "u" => {
                    while let Some(a) = all.get(i).filter(|s| alnum(s, 3..=8)) {
                        t.attributes.push(a.clone());
                        i += 1;
                    }
                    t.attributes.sort();
                    t.attributes.dedup();
                    while let Some(k) = all.get(i).filter(|s| alnum(s, 2..=2) && s.as_bytes()[1].is_ascii_alphabetic()) {
                        i += 1;
                        let first = i;
                        while all.get(i).is_some_and(|s| alnum(s, 3..=8)) {
                            i += 1;
                        }
                        if t.keyword(k).is_none() {
                            t.keywords.push((k.clone(), keyword_value(k, &all[first..i].join("-"))));
                        }
                    }
                    t.keywords.sort();
                }
                "t" => {
                    let mut text = String::from("t");
                    if all.get(i).is_some_and(|s| alpha(s, 2..=8)) {
                        text = text + "-" + &Tag::name(&all, &mut i)?.base().to_ascii_lowercase();
                    }
                    let mut fields: Vec<String> = Vec::new();
                    while let Some(k) = all.get(i).filter(|s| s.len() == 2 && s.as_bytes()[0].is_ascii_alphabetic() && s.as_bytes()[1].is_ascii_digit()) {
                        i += 1;
                        let first = i;
                        while all.get(i).is_some_and(|s| alnum(s, 3..=8)) {
                            i += 1;
                        }
                        if i == first {
                            return None;
                        }
                        let v = all[first..i].join("-");
                        fields.push(format!("{k}-{}", if k == "m0" && v == "names" { "prprname" } else { &v }));
                    }
                    fields.sort();
                    t.rest.push(fields.iter().fold(text, |s, f| s + "-" + f));
                }
                "x" => {
                    i = all.len();
                    if !all[from..].iter().all(|s| alnum(s, 1..=8)) {
                        return None;
                    }
                    t.rest.push(all[from - 1..].join("-"));
                }
                _ => {
                    i = end(i);
                    if !all[from..i].iter().all(|s| alnum(s, 2..=8)) {
                        return None;
                    }
                    t.rest.push(all[from - 1..i].join("-"));
                }
            }
            if i == from {
                return None;
            }
        }
        t.rest.sort_by_key(|r| (r.starts_with('x'), r.as_bytes()[0]));
        Some(t)
    }

    /// Reads language, script, region and variants from `i` on.
    fn name(all: &[String], i: &mut usize) -> Option<Tag> {
        let mut t = Tag::default();
        t.language = all.get(*i).filter(|s| alpha(s, 2..=3) || alpha(s, 5..=8))?.clone();
        *i += 1;
        if let Some(s) = all.get(*i).filter(|s| alpha(s, 4..=4)) {
            t.script = titled(s);
            *i += 1;
        }
        if let Some(s) = all.get(*i).filter(|s| is_region(s)) {
            t.region = s.to_ascii_uppercase();
            *i += 1;
        }
        while let Some(s) = all.get(*i).filter(|s| is_variant(s)) {
            if t.variants.contains(s) {
                return None;
            }
            t.variants.push(s.clone());
            *i += 1;
        }
        t.canonical();
        Some(t)
    }

    /// Replaces old names with those in use.
    fn canonical(&mut self) {
        let whole = match (self.language.as_str(), self.variants.first().map_or("", |v| v)) {
            ("art", "lojban") => "jbo",
            ("cel", "gaulish") => "xtg",
            ("zh", "guoyu") => "zh",
            ("zh", "hakka") => "hak",
            ("zh", "xiang") => "hsn",
            ("no", "bokmal") => "nb",
            ("no", "nynorsk") => "nn",
            ("aa", "saaho") => "ssy",
            ("hy", "arevela") => "hy",
            ("hy", "arevmda") => "hyw",
            _ => "",
        };
        if !whole.is_empty() {
            self.language = whole.into();
            self.variants.remove(0);
        }
        if self.language == "sgn" {
            let signs = [
                ("BR", "bzs"), ("CO", "csn"), ("DE", "gsg"), ("DK", "dsl"), ("ES", "ssp"), ("FR", "fsl"), ("GB", "bfi"), ("GR", "gss"), ("IE", "isg"),
                ("IT", "ise"), ("JP", "jsl"), ("MX", "mfs"), ("NI", "ncs"), ("NL", "dse"), ("NO", "nsl"), ("PT", "psr"), ("SE", "swl"), ("US", "ase"), ("ZA", "sfs"),
            ];
            if let Some(l) = find(&signs, &self.region) {
                self.language = l.into();
                self.region.clear();
            }
        }
        if let Some(new) = tables().languages.get(self.language.as_str()) {
            let mut parts = new.split('-');
            self.language = parts.next().unwrap_or("und").into();
            for p in parts {
                let to = if p.len() == 4 { &mut self.script } else { &mut self.region };
                if to.is_empty() {
                    *to = p.into();
                }
            }
        }
        let mut variants = std::mem::take(&mut self.variants);
        let both = variants.iter().any(|v| v == "hepburn") && variants.iter().any(|v| v == "heploc");
        variants.retain_mut(|v| {
            match v.as_str() {
                "arevela" | "arevmda" => return false,
                "hepburn" if both => return false,
                "heploc" => *v = "alalc97".into(),
                "polytoni" => *v = "polyton".into(),
                "aaland" => {
                    if self.region.is_empty() {
                        self.region = "AX".into();
                    }
                    return false;
                }
                _ => {}
            }
            true
        });
        variants.sort();
        variants.dedup();
        self.variants = variants;
        if let Some(new) = tables().regions.get(self.region.as_str()) {
            let mut place = Tag { language: self.language.clone(), script: self.script.clone(), ..Tag::default() };
            place.maximize();
            let heir = heirs(&self.region).split(' ').find(|h| *h == place.region && place.language != "en");
            self.region = heir.unwrap_or(new).into();
        }
    }

    /// Adds the likely script and region (UTS 35 §4.3).
    pub fn maximize(&mut self) {
        let l = &tables().likely;
        let (lang, script, region) = (&self.language, &self.script, &self.region);
        let found = [(true, script), (true, region)]
            .into_iter()
            .filter(|(_, p)| !p.is_empty() && lang != "und")
            .find_map(|(_, p)| l.get(&format!("{lang}-{p}")))
            .or_else(|| l.get(lang.as_str()));
        let found = found.copied().or_else(|| {
            if lang != "und" {
                return None;
            }
            let by = |p: &String| Some(p).filter(|p| !p.is_empty()).and_then(|p| l.get(&format!("und-{p}")));
            // A region alone says more than the script when both agree.
            match (by(script), by(region)) {
                (Some(s), Some(r)) => Some(if r.1 == script { *r } else { *s }),
                (Some(s), None) => Some(*s),
                (None, Some(r)) => Some(*r),
                (None, None) => Some(("en", "Latn", "US")),
            }
        });
        if let Some((l, s, r)) = found {
            if self.language == "und" {
                self.language = l.into();
            }
            if self.script.is_empty() {
                self.script = s.into();
            }
            if self.region.is_empty() {
                self.region = r.into();
            }
        }
    }
    fn minimize(&mut self) {
        let mut whole = self.clone();
        whole.maximize();
        let same = |script: &str, region: &str| {
            let mut t = Tag { language: whole.language.clone(), script: script.into(), region: region.into(), ..Tag::default() };
            t.maximize();
            (t.script == whole.script && t.region == whole.region).then(|| (script.to_string(), region.to_string()))
        };
        let short = same("", "").or_else(|| same("", &whole.region)).or_else(|| same(&whole.script, ""));
        let (script, region) = short.unwrap_or((whole.script.clone(), whole.region.clone()));
        (self.language, self.script, self.region) = (whole.language, script, region);
    }

    pub fn base(&self) -> String {
        [&self.language, &self.script, &self.region].into_iter().chain(&self.variants).filter(|p| !p.is_empty()).cloned().collect::<Vec<_>>().join("-")
    }
    /// Whether there is nothing but the name of a language.
    pub fn is_plain(&self) -> bool {
        self.keywords.is_empty() && self.attributes.is_empty() && self.rest.is_empty()
    }
    pub fn keyword(&self, k: &str) -> Option<&str> {
        self.keywords.iter().find(|x| x.0 == k).map(|x| x.1.as_str())
    }
    fn set_keyword(&mut self, k: &str, v: &str) {
        self.keywords.retain(|x| x.0 != k);
        self.keywords.push((k.into(), keyword_value(k, &v.to_ascii_lowercase())));
        self.keywords.sort();
    }

    /// The region whose habits count.
    fn place(&self) -> String {
        if let Some(r) = self.keyword("rg").filter(|r| r.len() >= 2) {
            return r[..2].to_ascii_uppercase();
        }
        let mut t = self.clone();
        t.maximize();
        t.region
    }
    fn usual(&self) -> Usual {
        tables().usual.get(self.place().as_str()).copied().unwrap_or(("gregory", if self.language == "en" && self.region == "001" { "h12" } else { "h23" }, 1, "67"))
    }
}

impl std::fmt::Display for Tag {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.base())?;
        let split = self.rest.iter().position(|r| r.as_bytes()[0] > b'u').unwrap_or(self.rest.len());
        for r in &self.rest[..split] {
            write!(f, "-{r}")?;
        }
        if !self.keywords.is_empty() || !self.attributes.is_empty() {
            f.write_str("-u")?;
            for a in &self.attributes {
                write!(f, "-{a}")?;
            }
            for (k, v) in &self.keywords {
                write!(f, "-{k}")?;
                if !v.is_empty() {
                    write!(f, "-{v}")?;
                }
            }
        }
        for r in &self.rest[split..] {
            write!(f, "-{r}")?;
        }
        Ok(())
    }
}

const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
/// The scripts that run from right to left.
const LEFTWARDS: &[&str] = &[
    "Adlm", "Arab", "Aran", "Armi", "Avst", "Chrs", "Cprt", "Elym", "Hatr", "Hebr", "Hung", "Khar", "Lydi", "Mand", "Mani", "Mend", "Merc", "Mero", "Narb", "Nbat",
    "Nkoo", "Orkh", "Palm", "Phli", "Phlp", "Phnx", "Prti", "Rohg", "Samr", "Sarb", "Sogd", "Sogo", "Syrc", "Thaa", "Yezi",
];

pub(super) fn locale(vm: &mut Vm, intl: ObjId) {
    let (_, p) = class(vm, intl, "Locale", 1, P::IntlLocale, |vm, _, args| {
        vm.need_new("Intl.Locale")?;
        let v = arg(args, 0);
        if !matches!(v, Value::Str(_) | Value::Obj(_)) {
            return Err(vm.type_error("First argument to Intl.Locale constructor can't be empty or missing"));
        }
        let bad = |vm: &mut Vm| vm.range_error("Incorrect locale information provided");
        let given = v.as_obj().and_then(|o| data(vm, o)).and_then(|d| if let Data::Locale(t) = d { Some(t.clone()) } else { None });
        let mut t = match given {
            Some(t) => t,
            None => {
                let s = vm.to_text(v)?;
                match Tag::parse(&s) {
                    Some(t) => t,
                    None => return Err(bad(vm)),
                }
            }
        };
        let o = Options::new(vm, arg(args, 1), true)?;
        let tests: [(&str, fn(&str) -> bool); 4] = [
            ("language", |s| alpha(s, 2..=3) || alpha(s, 5..=8)),
            ("script", |s| alpha(s, 4..=4)),
            ("region", is_region),
            ("variants", |s| {
                let l: Vec<String> = s.split('-').map(str::to_ascii_lowercase).collect();
                l.iter().enumerate().all(|(i, v)| is_variant(v) && !l[..i].contains(v))
            }),
        ];
        let mut changed = false;
        for (i, (name, test)) in tests.into_iter().enumerate() {
            let Some(s) = o.text(vm, name)? else { continue };
            if !test(&s) {
                return Err(bad(vm));
            }
            changed = true;
            match i {
                0 => t.language = s.to_ascii_lowercase(),
                1 => t.script = titled(&s),
                2 => t.region = s.to_ascii_uppercase(),
                _ => t.variants = s.split('-').map(str::to_ascii_lowercase).collect(),
            }
        }
        if changed {
            t.canonical();
        }
        let is_type = |v: &str| v.split('-').all(|p| alnum(p, 3..=8));
        for (name, k) in [("calendar", "ca"), ("collation", "co"), ("firstDayOfWeek", "fw"), ("hourCycle", "hc"), ("caseFirst", "kf"), ("numeric", "kn"), ("numberingSystem", "nu")] {
            let v = match name {
                "hourCycle" => o.one_of(vm, name, &["h11", "h12", "h23", "h24"])?.map(str::to_string),
                "caseFirst" => o.one_of(vm, name, &["upper", "lower", "false"])?.map(str::to_string),
                "numeric" => o.flag(vm, name)?.map(|n| n.to_string()),
                "firstDayOfWeek" => o.text(vm, name)?.map(|d| match d.as_str() {
                    "0" => "sun".into(),
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" => DAYS[d.as_bytes()[0] as usize - 49].into(),
                    _ => d,
                }),
                _ => o.text(vm, name)?,
            };
            if let Some(v) = v {
                if !is_type(&v) {
                    return Err(bad(vm));
                }
                t.set_keyword(k, &v);
            }
        }
        make(vm, P::IntlLocale, Data::Locale(t))
    });
    vm.method(p, "toString", 0, |vm, this, _| {
        let t = this!(vm, this, "Intl.Locale.prototype.toString", Data::Locale(t) => t.to_string());
        Ok(vm.new_str(t))
    });
    fn likely(vm: &mut Vm, this: Value, name: &str, f: fn(&mut Tag)) -> Res {
        let mut t = match this.as_obj().and_then(|o| data(vm, o)) {
            Some(Data::Locale(t)) => t.clone(),
            _ => return vm.incompatible(name, this),
        };
        f(&mut t);
        let kind = Kind::Intl(Box::new(IntlObject { bound: Value::Undefined, data: Data::Locale(t) }));
        Ok(Value::Obj(vm.new_kind(P::IntlLocale, kind)))
    }
    vm.method(p, "maximize", 0, |vm, this, _| likely(vm, this, "Intl.Locale.prototype.maximize", Tag::maximize));
    vm.method(p, "minimize", 0, |vm, this, _| likely(vm, this, "Intl.Locale.prototype.minimize", Tag::minimize));
    macro_rules! getters {
        ($($name:literal $f:expr;)*) => { $(
            vm.getter(p, $name, |vm, this, _| {
                let t = this!(vm, this, $name, Data::Locale(t) => t.clone());
                let f: fn(&Tag) -> Option<String> = $f;
                Ok(match f(&t) {
                    Some(s) => vm.new_str(s),
                    None => Value::Undefined,
                })
            });
        )* };
    }
    fn typed(t: &Tag, k: &str) -> Option<String> {
        t.keyword(k).map(|v| if v.is_empty() { "true" } else { v }.to_string())
    }
    getters! {
        "language" |t| Some(t.language.clone());
        "script" |t| Some(t.script.clone()).filter(|s| !s.is_empty());
        "region" |t| Some(t.region.clone()).filter(|s| !s.is_empty());
        "variants" |t| Some(t.variants.join("-")).filter(|s| !s.is_empty());
        "baseName" |t| Some(t.base());
        "calendar" |t| typed(t, "ca");
        "caseFirst" |t| t.keyword("kf").map(str::to_string);
        "collation" |t| typed(t, "co");
        "firstDayOfWeek" |t| typed(t, "fw");
        "hourCycle" |t| typed(t, "hc");
    }
    vm.getter(p, "numeric", |vm, this, _| {
        let t = this!(vm, this, "numeric", Data::Locale(t) => t.clone());
        Ok((t.keyword("kn") == Some("")).into())
    });
    getters! {
        "numberingSystem" |t| typed(t, "nu");
    }
    macro_rules! lists {
        ($($name:literal $f:expr;)*) => { $(
            vm.method(p, $name, 0, |vm, this, _| {
                let t = this!(vm, this, $name, Data::Locale(t) => t.clone());
                let f: fn(&Tag) -> Vec<String> = $f;
                let l = f(&t).into_iter().map(|s| vm.new_str(s)).collect();
                Ok(Value::Obj(vm.new_array(l)))
            });
        )* };
    }
    lists! {
        "getCalendars" |t| typed(t, "ca").map_or_else(|| t.usual().0.split(',').map(str::to_string).collect(), |c| vec![c]);
        "getCollations" |t| typed(t, "co").map_or_else(|| {
            let l: &[&str] = match t.language.as_str() {
                "ar" => &["compat", "emoji", "eor"],
                "de" => &["emoji", "eor", "phonebk"],
                "bn" | "es" | "fi" | "kn" | "sv" | "vi" => &["emoji", "eor", "trad"],
                "ja" => &["emoji", "eor", "unihan"],
                "ko" => &["emoji", "eor", "searchjl", "unihan"],
                "zh" => &["emoji", "eor", "pinyin", "stroke", "zhuyin"],
                _ => &["emoji", "eor"],
            };
            l.iter().map(|s| s.to_string()).collect()
        }, |c| vec![c]);
        "getHourCycles" |t| vec![typed(t, "hc").unwrap_or_else(|| if t.language == "fr" { "h23" } else { t.usual().1 }.into())];
        "getNumberingSystems" |t| vec![typed(t, "nu").unwrap_or_else(|| match (t.language.as_str(), t.region.as_str()) {
            ("ar", "BH" | "DJ" | "EG" | "ER" | "IL" | "IQ" | "JO" | "KM" | "KW" | "LB" | "MR" | "OM" | "PS" | "QA" | "SA" | "SD" | "SO" | "SS" | "SY" | "TD" | "YE") => "arab",
            ("bn", _) => "beng",
            ("fa", _) | ("ur", "IN") => "arabext",
            ("mr", _) => "deva",
            _ => "latn",
        }.into())];
    }
    vm.method(p, "getTimeZones", 0, |vm, this, _| {
        let t = this!(vm, this, "Intl.Locale.prototype.getTimeZones", Data::Locale(t) => t.clone());
        if t.region.is_empty() {
            return Ok(Value::Undefined);
        }
        let l = tables().zones.get(t.region.as_str()).cloned().unwrap_or_default().into_iter().map(|z| vm.new_str(z)).collect();
        Ok(Value::Obj(vm.new_array(l)))
    });
    vm.method(p, "getTextInfo", 0, |vm, this, _| {
        let mut t = this!(vm, this, "Intl.Locale.prototype.getTextInfo", Data::Locale(t) => t.clone());
        t.maximize();
        let d = vm.new_str(if LEFTWARDS.contains(&t.script.as_str()) { "rtl" } else { "ltr" });
        Ok(record(vm, &[("direction", d)]))
    });
    vm.method(p, "getWeekInfo", 0, |vm, this, _| {
        let t = this!(vm, this, "Intl.Locale.prototype.getWeekInfo", Data::Locale(t) => t.clone());
        let (_, _, first, weekend) = t.usual();
        let own = t.keyword("fw").and_then(|d| DAYS.iter().position(|x| *x == d)).map(|i| i as u8 + 1);
        let l = weekend.bytes().map(|b| Value::from((b - b'0') as f64)).collect();
        let weekend = Value::Obj(vm.new_array(l));
        Ok(record(vm, &[("firstDay", Value::from(own.unwrap_or(first) as f64)), ("weekend", weekend)]))
    });
}
