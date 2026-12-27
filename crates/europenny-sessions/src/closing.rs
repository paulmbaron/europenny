//! A closing question in the same sentence as what it follows: "yes to all
//! - what makes it live?". Pure decisions on the text.
//!
//! Strict on both sides, as a wrong cut would make half a question a quote:
//! the part before must open like an answer or a statement, the part after
//! like a question. Anything else stays one question.
//!
//! And whether a question asks for a yes to the statement before it, or
//! takes it back ([`asks_for_a_nod`]). Any other question leaves it alone.

use crate::kinds::folded;

const ANSWERS: &str = " yes yep yeah no nope ok okay sure fine agreed correct exactly right good \
     great perfect ja nein jo genau gut klar einverstanden gerne richtig korrekt perfekt super \
     stimmt passt approved accepted confirmed absolutely definitely sounds alright done lgtm \
     jawohl ";
/// Openings of a statement of two words or more: the person, or what is to
/// be done.
const STATEMENTS: &str = " i we ich wir keep take use go leave skip make cancel behalte nimm \
     nutze lass mach kuendige ";
/// Last words that lead into a question ("I wonder, should we go?").
const LEADS: &str = " think guess wonder wondering know ask asking question idea unsure sure \
     denke glaube meine frage mich weiss ahnung unsicher sicher ";
/// Words that may limit what was said before.
const LIMITS: &str = " if but unless only except provided wenn falls aber nur sofern solange \
     ausser jedoch sondern vorausgesetzt ";
const QUESTION_WORDS: &str = " what why how who whom whose which when where was warum wieso \
     weshalb wie wer wen wem wessen welche welcher welches welchen welchem wann wo wohin woher \
     womit wofuer ";
const VERBS: &str = " am is are was were do does did can could will would shall should may might \
     must has have had isn aren wasn weren don doesn didn couldn wouldn shouldn hasn haven can't \
     won't ist sind war waren bin bist seid hat haben habe hast hatte hatten wird werden wirst \
     wuerde wuerden kann koennen kannst koennte koennten koenntest soll sollen sollst sollte \
     sollten darf duerfen muss muessen will wollen willst wollt mag moechte moechtest gibt geht \
     macht reicht gibts gehts kostet kommt brauche brauchst braucht brauchen meinst weisst ";

fn among(list: &str, word: &str) -> bool {
    !word.is_empty() && list.contains(&format!(" {word} "))
}

/// The word without case, punctuation and what follows an apostrophe
/// ("what's", "isn't").
fn plain(word: &str) -> String {
    let w = folded(word).replace('\u{2019}', "'");
    let w = w.trim_matches(|c: char| !c.is_alphanumeric());
    match w {
        "can't" | "won't" => w.to_string(),
        _ => w.split('\'').next().unwrap_or_default().to_string(),
    }
}

fn plain_words(words: &[&str]) -> Vec<String> {
    let all = words.iter().map(|w| plain(w));
    all.filter(|w| !w.is_empty()).collect()
}

/// True when `words` stand on their own as an answer or a statement.
fn states(words: &[String]) -> bool {
    let [first, rest @ ..] = words else {
        return false;
    };
    let last = rest.last().map(String::as_str).unwrap_or_default();
    let unsure = matches!(last, "nicht" | "not") && words.iter().any(|w| w == "weiss");
    let about = first == "passt" && !rest.is_empty();
    let order = first == "do" && matches!(rest.first().map(String::as_str), Some("it" | "so"));
    (order || among(ANSWERS, first) && !about || among(STATEMENTS, first) && !rest.is_empty())
        && !among(LEADS, last)
        && !unsure
}

/// True when `words` begin as a question: a question word, or a verb with
/// at least two words behind it ("do we?" only asks for a nod).
fn asks(words: &[String]) -> bool {
    words
        .first()
        .is_some_and(|w| among(QUESTION_WORDS, w) || among(VERBS, w) && words.len() > 2)
}

/// Where the closing question of the sentence `words` begins, when a dash or
/// a line break (`breaks(i)`: before word `i`) sets it off from an answer or
/// a statement: the number of words of that part and the index of the
/// question's first word. The first place a question begins decides. Never at
/// a comma or a colon: "we cancel, did he say?" is one question. `None` too
/// when the question may limit what stands before it ("yes - can we do it
/// only if he pays?"), also where "if" only means "whether".
pub(crate) fn closing_question(
    words: &[&str],
    breaks: impl Fn(usize) -> bool,
) -> Option<(usize, usize)> {
    let dash = |w: &str| matches!(w, "-" | "--" | "\u{2013}" | "\u{2014}");
    let at = (1..words.len()).find(|&i| {
        (dash(words[i - 1]) || breaks(i)) && !dash(words[i]) && asks(&plain_words(&words[i..]))
    })?;
    let mut end = at;
    while end > 0 && dash(words[end - 1]) {
        end -= 1;
    }
    let limited = plain_words(&words[at..]).iter().any(|w| among(LIMITS, w));
    (!limited && states(&plain_words(&words[..end]))).then_some((end, at))
}

/// What asks for a yes as the whole question, or as its last part after a
/// comma or a dash.
const NODS: &str = "|right|ok|okay|alright|all right|fine|good|yes|yeah|no|not|or|or not|agreed|\
     correct|true|deal|sure|really|ok so|okay so|ok with you|okay with you|fine with you|\
     ok for you|okay for you|is that so|isn that so|does that work|would that work|thoughts|\
     any thoughts|ja|nein|ne|nee|nicht|doch nicht|oder|oder nicht|oder doch nicht|nicht wahr|\
     gell|stimmt|stimmt das|das stimmt|richtig|richtig so|korrekt|gut|passt|passt das|das passt|\
     passt das so|einverstanden|in ordnung|sicher|wirklich|";
/// Last words that ask for a yes without a comma too, when the question does
/// not open like one ("that works right?").
const TAGS: &str = " right ok okay no yes correct ja ne gell richtig ";
/// Openings, of the question or of a part of it, that ask what the other
/// thinks of what was said.
const OPINIONS: [&str; 62] = [
    "good idea",
    "gute idee",
    "wdyt",
    "your thoughts",
    "what would you do",
    "does this work for",
    "is this working for",
    "is that working for",
    "are we sure",
    "sind wir sicher",
    "sind wir uns sicher",
    "was wuerdest du machen",
    "was wuerdest du tun",
    "wie siehst du das",
    "spricht was dagegen",
    "spricht etwas dagegen",
    "hab ich recht",
    "geht das klar",
    "would you agree",
    "do you agree",
    "don you agree",
    "dont you agree",
    "you agree",
    "do you disagree",
    "don you think",
    "dont you think",
    "what do you think",
    "what do you say",
    "what would you say",
    "how does that sound",
    "does that make sense",
    "does this make sense",
    "does it make sense",
    "would that make sense",
    "would it make sense",
    "that makes sense",
    "makes sense",
    "make sense",
    "sounds good",
    "sound good",
    "does that work for",
    "would that work for",
    "am i right",
    "any objections",
    "was meinst du",
    "was denkst du",
    "was sagst du",
    "was haeltst du davon",
    "wie findest du das",
    "siehst du das auch",
    "siehst du das so",
    "siehst du das anders",
    "stimmst du zu",
    "stimmst du mir zu",
    "macht das sinn",
    "macht es sinn",
    "das macht sinn",
    "ergibt das sinn",
    "passt das fuer",
    "passt dir das",
    "ist dir das recht",
    "habe ich recht",
];
/// Openings that ask for an opinion on what follows them, which counts only
/// when that is a judgement ("do you think that is wise?").
const THINKS: [&str; 6] = [
    "do you think",
    "do you find",
    "findest du",
    "meinst du",
    "denkst du",
    "glaubst du",
];
/// The parts of a judgement: "is that still ok", "das ist doch richtig".
const JUDGED: &str = " that this it das dies es you du ";
const JUDGING: &str = " is isn isnt are aren arent was would wouldn wouldnt be does doesn doesnt \
     sound sounds look looks seem seems ist waere war bist klingt ";
const BETWEEN: &str = " also all really still so then even not nicht auch wirklich denn dann doch \
     alles noch ";
const JUDGEMENTS: &str = " ok okay right fine correct good alright agreed sensible reasonable wise \
     wrong bad sure smart richtig korrekt gut sinnvoll vernuenftig einverstanden falsch schlecht sicher ";
/// What is judged when an article stands before it ("a good idea"), so that
/// "is that a good brand?" is no judgement of the statement.
const ARTICLES: &str = " a an the ein eine der die das ";
const JUDGED_THINGS: &str = " idea plan choice decision solution mistake call move idee entscheidung \
     wahl loesung fehler ";
/// Openings that limit, doubt or turn round what was said before.
const TURNS: [&str; 33] = [
    "but",
    "unless",
    "except",
    "only if",
    "only when",
    "even if",
    "not if",
    "what if",
    "if",
    "as long as",
    "provided",
    "however",
    "or",
    "rather not",
    "aber",
    "ausser",
    "nur wenn",
    "nur falls",
    "auch wenn",
    "nicht wenn",
    "was wenn",
    "was ist wenn",
    "es sei denn",
    "falls",
    "wenn",
    "sofern",
    "solange",
    "vorausgesetzt",
    "jedoch",
    "oder",
    "doch lieber",
    "lieber doch",
    "lieber nicht",
];
/// What after "but" or "aber" is a doubt, though it opens as a question.
const DOUBTS: [&str; 11] = [
    "what if",
    "what about",
    "what happens if",
    "why",
    "was wenn",
    "was ist wenn",
    "was ist mit",
    "warum",
    "wieso",
    "weshalb",
    "wozu",
];
/// Openings of a request to the assistant.
const REQUESTS: [&str; 9] = [
    "can you",
    "could you",
    "would you",
    "will you",
    "kannst du",
    "koenntest du",
    "wuerdest du",
    "koennen sie",
    "koennten sie",
];
const REQUEST_TAILS: &str = " ok okay yes yeah ja ";
/// The words of a question that only takes up what was said ("do we really
/// do that now").
const ECHOES: &str = " it that this das dies es so do machen tun not nicht really wirklich \
     actually even just still also auch denn dann doch then lieber now jetzt way or oder ";
const ITS: &str = " it that this das dies es ";
const SHOULDS: &str = " should shouldn shouldnt soll sollen sollte sollten ";
const CONFIRMING: &str = " can could would will you me kannst koenntest wuerdest du mir that this \
     it das dies es so please bitte confirm bestaetigen ";
/// Words a question may begin with before what it really opens with.
const LEAD_INS: &str = " and und so also then dann well na hm hmm oh ah wait warte ";
const YES_OR_NO: &str = " yes yeah ok okay no ja nein ";
const PRONOUNS: &str = " i we you he she it they this that ich wir du er sie es ihr man das ";
/// Verbs of a tag beside [`VERBS`], also as typed without the apostrophe.
const TAG_VERBS: &str = " shall machen nehmen lassen isnt arent wasnt werent dont doesnt didnt cant wont \
     shouldnt wouldnt couldnt hasnt havent ";

/// `words` without the leading ones of the lists `skip`.
fn after_words<'a>(words: &'a [String], skip: &[&str]) -> &'a [String] {
    let n = words
        .iter()
        .take_while(|w| skip.iter().any(|l| among(l, w)))
        .count();
    &words[n..]
}

/// The words behind the first of `openings` that `words` begin with.
fn behind<'a>(words: &'a [String], openings: &[&str]) -> Option<&'a [String]> {
    openings.iter().find_map(|o| {
        let n = o.split(' ').count();
        (words.len() >= n && o.split(' ').eq(words[..n].iter().map(String::as_str)))
            .then(|| &words[n..])
    })
}

/// A verb and a pronoun alone: "do we?", "isn't it?", "sollen wir nicht?".
fn is_tag(words: &[String]) -> bool {
    let rest: Vec<&String> = words
        .iter()
        .filter(|w| !matches!(w.as_str(), "not" | "nicht"))
        .collect();
    matches!(rest[..], [verb, who]
        if (among(VERBS, verb) || among(TAG_VERBS, verb)) && among(PRONOUNS, who))
}

/// A judgement of what was said: "is that ok", "das ist doch richtig", "is
/// it a good idea". A plain "it" or "that" is none ("does it fit?").
fn judges(words: &[String]) -> bool {
    let skip_one =
        |w: &'_ [String], list: &str| usize::from(w.first().is_some_and(|x| among(list, x)));
    let w = &words[skip_one(words, JUDGING)..];
    if skip_one(w, JUDGED) == 0 {
        return false;
    }
    let w = after_words(&w[1..], &[JUDGING, BETWEEN]);
    match w {
        [article, rest @ ..] if among(ARTICLES, article) => {
            rest.iter().take(2).any(|x| among(JUDGED_THINGS, x))
        }
        [a, b, ..] if a == "in" && b == "ordnung" => true,
        [x, ..] => among(JUDGEMENTS, x),
        [] => false,
    }
}

/// The words of a question in its parts, set off by a comma, a dash or the
/// like; no part is empty.
fn parts_of(question: &str) -> Vec<Vec<String>> {
    let spaced = question.replace(['\u{2013}', '\u{2014}'], " - ");
    let mut parts: Vec<Vec<String>> = vec![Vec::new()];
    for token in spaced.split_whitespace() {
        let word = plain(token);
        if word.is_empty() && token.starts_with('-') || token.starts_with('(') {
            parts.push(Vec::new());
        }
        if let Some(part) = parts.last_mut()
            && !word.is_empty()
        {
            part.push(word);
        }
        if token.ends_with([',', ';', ':', ')', '\u{2026}']) || token.ends_with("...") {
            parts.push(Vec::new());
        }
    }
    parts.retain(|p| !p.is_empty());
    parts
}

/// Take the leading [`LEAD_INS`] off, and parts that hold nothing else.
fn trim_lead_ins(parts: &mut Vec<Vec<String>>) {
    while let Some(first) = parts.first_mut() {
        *first = after_words(first, &[LEAD_INS]).to_vec();
        if !first.is_empty() {
            break;
        }
        parts.remove(0);
    }
}

/// "should we do that", "sollen wir das wirklich machen", and with one verb
/// of its own after "should": "should we keep it".
fn asks_to_do_it(words: &[String]) -> bool {
    let [verb, who, rest @ ..] = words else {
        return false;
    };
    let own = rest.iter().filter(|w| !among(ECHOES, w)).count();
    (among(VERBS, verb) || among(TAG_VERBS, verb))
        && matches!(who.as_str(), "we" | "i" | "wir" | "ich")
        && (own == 0 || own == 1 && among(SHOULDS, verb) && rest.iter().any(|w| among(ITS, w)))
}

/// "can you confirm that", "kannst du das bestaetigen": nothing but that.
fn asks_to_confirm(words: &[String]) -> bool {
    words.iter().all(|w| among(CONFIRMING, w))
        && words.iter().any(|w| w == "confirm" || w == "bestaetigen")
}

/// A request to the assistant: "can you add it", "trag das bitte ein".
fn is_request(part: &[String]) -> bool {
    behind(part, &REQUESTS).is_some()
        || part.len() > 1
            && !among(VERBS, &part[0])
            && part.iter().any(|w| w == "please" || w == "bitte")
}

/// What follows a "but" is a request or a question of its own, not a doubt.
fn goes_on(parts: &[Vec<String>]) -> bool {
    parts.first().is_some_and(|p| {
        is_request(p) || among(QUESTION_WORDS, &p[0]) && behind(p, &DOUBTS).is_none()
    })
}

/// The most words looked at for the question mark of [`opens_a_question`].
const QUESTION_WORDS_MOST: usize = 80;

/// True when `text` runs up to a question mark as one sentence that opens
/// like a question ([`asks`]), within [`QUESTION_WORDS_MOST`] words, so that
/// a long list of numbers is not read to its end at each of them.
pub(crate) fn opens_a_question(text: &str) -> bool {
    let mut words = Vec::new();
    for w in text.split(' ').take(QUESTION_WORDS_MOST) {
        words.push(w);
        if w.ends_with('?') {
            return asks(&plain_words(&words));
        }
        if crate::transcript::ends_with_mark(w) {
            return false;
        }
    }
    false
}

/// True when the question asks for a yes to the statement it follows, or
/// takes it back: a nod ("right?", "..., oder?", "do we?"), a judgement of it
/// ("would you agree on that?", "ist das ok?"), or an opening that limits or
/// turns it round ("unless it rains?", "oder doch behalten?"). Any other
/// question ("what does the insurance cost?", "does it fit?") is a matter of
/// its own. A pure decision on the text of one question.
pub(crate) fn asks_for_a_nod(question: &str) -> bool {
    let mut parts = parts_of(question);
    trim_lead_ins(&mut parts);
    // "but can you add the dates?" goes on to something else.
    if let [first, ..] = parts.as_mut_slice()
        && first.first().is_some_and(|w| w == "but" || w == "aber")
    {
        let but = first.remove(0);
        trim_lead_ins(&mut parts);
        if !goes_on(&parts) {
            parts.insert(0, vec![but]);
        }
    }
    // The "ok?" after a request asks for the request.
    if parts.first().is_some_and(|p| is_request(p))
        && let Some(last) = parts.last_mut()
        && last.last().is_some_and(|w| among(REQUEST_TAILS, w))
    {
        last.pop();
        parts.retain(|p| !p.is_empty());
    }
    let all = parts.concat();
    let (Some(first), Some(last)) = (parts.first(), parts.last()) else {
        return false;
    };
    let nods = |w: &[String]| !w.is_empty() && NODS.contains(&format!("|{}|", w.join(" ")));
    let tail = after_words(last, &[LEAD_INS]);
    let tagged = match all.as_slice() {
        [first, .., end] => {
            matches!(end.as_str(), "or" | "oder")
                || among(TAGS, end) && !among(QUESTION_WORDS, first) && !among(VERBS, first)
        }
        _ => false,
    };
    let asked_of_it = |part: &Vec<String>| {
        let w = after_words(part, &[LEAD_INS]);
        let thought = behind(w, &THINKS);
        behind(w, &OPINIONS).is_some()
            || judges(w)
            || asks_to_do_it(w)
            || asks_to_confirm(w)
            || thought.is_some_and(|t| t.is_empty() || nods(t) || t == ["so"] || judges(t))
    };
    // "no, we keep it?"
    let denied = parts.len() > 1 && matches!(first.join(" ").as_str(), "no" | "nein" | "nee");
    // "wenn ich das Bett bestelle, wann kommt es?" limits its own question.
    let own_condition = matches!(first[0].as_str(), "if" | "wenn" | "falls")
        && parts[1..].iter().any(|p| {
            among(QUESTION_WORDS, &p[0]) && !matches!(p[1..].concat().as_str(), "then" | "dann")
        });
    let turned = !own_condition && behind(&all, &TURNS).is_some()
        || among(YES_OR_NO, &first[0])
            && behind(after_words(&all, &[LEAD_INS, YES_OR_NO]), &TURNS).is_some();
    nods(last)
        || nods(tail)
        || is_tag(tail)
        || tagged
        || denied
        || parts.iter().any(asked_of_it)
        || turned
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cut(text: &str) -> Option<(String, String)> {
        let words: Vec<&str> = text.split(' ').collect();
        closing_question(&words, |_| false)
            .map(|(e, i)| (words[..e].join(" "), words[i..].join(" ")))
    }

    #[test]
    fn a_question_set_off_from_an_answer_is_cut_off() {
        for (head, sep, question) in [
            ("yes to all", " - ", "what makes it live from the X?"),
            ("ok", " - ", "which one is cheaper?"),
            ("we keep the car", " - ", "what does the insurance cost?"),
            ("Keep the car", " - ", "is the insurance paid?"),
            (
                "No, not this year",
                " \u{2013} ",
                "can't we wait until May?",
            ),
            ("ja, machen wir so", " - ", "wann ist der Termin?"),
            ("Wir kündigen", " - ", "können wir das online machen?"),
            ("ich nehme B", " - ", "was kostet das?"),
            ("approved", " - ", "when is it live?"),
            ("sounds good", " - ", "what comes next?"),
            ("do it", " - ", "how long does it take?"),
            (
                "yes, but only if the rent stays",
                " - ",
                "what does it cost?",
            ),
        ] {
            let (h, q) = cut(&format!("{head}{sep}{question}")).unwrap_or_else(|| panic!("{head}"));
            assert_eq!(h, head);
            assert_eq!(q, question);
        }
    }

    #[test]
    fn what_is_one_question_stays_one() {
        for text in [
            "should we cancel, yes or no?",
            "keep the car - or not?",
            "the car, should we keep it?",
            "if it rains, do we go?",
            "wenn der Vertrag endet, was machen wir?",
            "what do you think, should we cancel?",
            "I wonder, should we cancel?",
            "I wonder, should we cancel, what do you think?",
            "ich weiß nicht, sollen wir kündigen?",
            "ich frage mich: sollen wir kündigen?",
            "my question: what does it cost?",
            "we keep the car, do we?",
            "we cancel, when the lease ends?",
            "we take B, which is cheaper?",
            "wir behalten das Auto, wie besprochen?",
            "passt das, was meinst du?",
            "we cancel - right?",
            "yes to all what makes it live?",
            "yes, but only if the rent stays, ok?",
            "yes - but what does it cost?",
            "yes, unless it rains?",
            "ja, aber nur wenn die Miete bleibt, ok?",
            "do we keep it, what does it cost?",
            "yes?",
            "wir kündigen, hat er gesagt?",
            "yes, can we wait until he pays?",
            "ja, geht das auch ohne Kaution?",
            "ok, which one is cheaper?",
            "Keep the car: is the insurance paid?",
            "yes - can we do it only if he pays?",
            "ja - geht das auch, wenn er nicht zahlt?",
        ] {
            assert_eq!(cut(text), None, "{text}");
        }
    }

    /// What holds the statement before it back, by family.
    #[test]
    fn a_question_that_asks_for_a_yes_or_takes_it_back() {
        for q in [
            // a nod, alone or as the tail
            "right?",
            "ok?",
            "okay?",
            "no?",
            "yes?",
            "or not?",
            "or?",
            "agreed?",
            "correct?",
            "isn't it?",
            "isn\u{2019}t it?",
            "isnt it?",
            "don't you think?",
            "do we?",
            "should we?",
            "shouldn't we?",
            "so, right?",
            "we can do that, can't we?",
            "that works - right?",
            "that works \u{2014} right?",
            "that works right?",
            "yes or no?",
            "oder?",
            "oder nicht?",
            "oder doch nicht?",
            "ne?",
            "nicht wahr?",
            "stimmt's?",
            "richtig?",
            "passt das?",
            "einverstanden?",
            "das passt so oder?",
            "das geht so, oder?",
            "sollen wir?",
            // a judgement of it
            "would you agree on the granularity?",
            "do you agree?",
            "what do you think about that?",
            "before I call, what do you think?",
            "is that ok?",
            "is this right?",
            "is it fine with you?",
            "is that still correct?",
            "is that a good idea?",
            "does that make sense?",
            "sounds good?",
            "that's fine?",
            "are you ok with that?",
            "do you think that is wise?",
            "was meinst du dazu?",
            "was denkst du?",
            "findest du das gut?",
            "ist das ok?",
            "ist das so richtig?",
            "ist das sinnvoll?",
            "w\u{e4}re das in Ordnung?",
            "ist das eine gute Idee?",
            "macht das Sinn?",
            "should we do that?",
            "should we really do it now?",
            "should we keep it?",
            "can we do that?",
            "do we do it that way or not?",
            "sollen wir das wirklich machen?",
            "machen wir das so?",
            "kann ich das so machen?",
            "can you confirm?",
            "can you confirm that?",
            "can you confirm that, yes?",
            "kannst du das best\u{e4}tigen?",
            "good idea?",
            "gute Idee?",
            "what would you do?",
            "was w\u{fc}rdest du machen?",
            "wdyt?",
            "your thoughts?",
            "is that smart?",
            "is that the right call?",
            "does this work for you?",
            "are we sure?",
            "wie siehst du das?",
            "spricht was dagegen?",
            "hab ich recht?",
            "geht das klar?",
            "can you note that, right?",
            "would you agree, yes?",
            "no, please keep it, ok?",
            "put it in there, ok?",
            // limits it, doubts it or turns it round
            "but what about the deposit?",
            "but what if he refuses?",
            "but then, what if it rains?",
            "but only if he pays?",
            "but should we wait?",
            "but why?",
            "but what do you think?",
            "but is it dry?",
            "aber was wenn es regnet?",
            "aber sollen wir warten?",
            "if it rains, what then?",
            "if it rains, do we go?",
            "yes, if he pays, when do we start?",
            "unless it rains?",
            "only if he pays?",
            "except on Sundays?",
            "if the rent stays?",
            "and if it rains?",
            "what if it rains?",
            "or should we wait?",
            "yes, but only if he pays?",
            "no, we keep it?",
            "au\u{df}er im Mai?",
            "nur wenn er zahlt?",
            "es sei denn, es regnet?",
            "falls er zahlt?",
            "wenn die Miete bleibt?",
            "oder sollen wir warten?",
        ] {
            assert!(asks_for_a_nod(q), "{q}");
        }
    }

    /// A matter of its own, also with "it" or "that" in it.
    #[test]
    fn any_other_question_leaves_the_statement_alone() {
        for q in [
            "what does the insurance cost?",
            "put few more in?",
            "put some more in there?",
            "does it fit the dock?",
            "is there any dish that needs it?",
            "what makes it live from the X?",
            "Can you check?",
            "Do you know if I need to sign?",
            "ok, which one is cheaper?",
            "is it paid?",
            "is that a good brand?",
            "is the key on the right?",
            "do you think the shop is open?",
            "when is it due?",
            "how much is that?",
            "was kostet die Versicherung?",
            "wann ist der Termin?",
            "passt das in den Keller?",
            "gibt es das auch in blau?",
            "ist das die Rechnung vom Mai?",
            "kannst du das eintragen?",
            "meinst du die Rechnung vom Mai?",
            "wer macht das?",
            "is that a problem with this recipe?",
            "gibts die auch in Schwarz?",
            "can you do that?",
            "can you check the next one?",
            "can you confirm the appointment with the plumber?",
            "how do we do that?",
            "can we park there?",
            "can you note that, yes?",
            "can you note that ok?",
            "trag das bitte ein, ok?",
            "please add it, ok?",
            "k\u{f6}nntest du das eintragen, ja?",
            "wenn ich das Bett bestelle, wann kommt es?",
            "if I order the bed, when does it come?",
            "falls es regnet, wo stehen die Schirme?",
            "but can you add the dates?",
            "but how long does it take?",
            "but please add it, ok?",
            "aber wo finde ich die Best\u{e4}tigung?",
            "aber wann kommt die Rechnung?",
            "?",
            "",
        ] {
            assert!(!asks_for_a_nod(q), "{q}");
        }
    }

    /// A long list of numbers is not read to its end at each of them.
    #[test]
    fn a_question_is_looked_for_only_so_far() {
        assert!(opens_a_question("can you add it?"));
        assert!(!opens_a_question("can you add it. or not?"));
        let far = format!("is {}?", "it so ".repeat(QUESTION_WORDS_MOST).trim_end());
        assert!(!opens_a_question(&far));
    }
}
