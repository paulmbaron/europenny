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
     macht reicht kostet kommt brauche brauchst braucht brauchen meinst weisst ";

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
const OPINIONS: [&str; 44] = [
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
     wrong bad sure richtig korrekt gut sinnvoll vernuenftig einverstanden falsch schlecht sicher ";
/// What is judged when an article stands before it ("a good idea"), so that
/// "is that a good brand?" is no judgement of the statement.
const ARTICLES: &str = " a an the ein eine der die das ";
const JUDGED_THINGS: &str = " idea plan choice decision solution problem mistake idee entscheidung \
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
/// Words a question may begin with before what it really opens with.
const LEAD_INS: &str = " and und so also then dann well na hm hmm oh ah wait warte ";
const YES_OR_NO: &str = " yes yeah ok okay no ja nein ";
const PRONOUNS: &str = " i we you he she it they this that ich wir du er sie es ihr man das ";
/// Verbs of a tag beside [`VERBS`], also as typed without the apostrophe.
const TAG_VERBS: &str = " shall machen isnt arent wasnt werent dont doesnt didnt cant wont \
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

/// True when the question asks for a yes to the statement it follows, or
/// takes it back: a nod ("right?", "..., oder?", "do we?"), a judgement of it
/// ("would you agree on that?", "ist das ok?"), or an opening that limits or
/// turns it round ("unless it rains?", "oder doch behalten?"). Any other
/// question ("what does the insurance cost?", "does it fit?") is a matter of
/// its own. A pure decision on the text of one question.
pub(crate) fn asks_for_a_nod(question: &str) -> bool {
    // Its parts, set off by a comma, a dash or the like.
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
    let all = parts.concat();
    let Some(last) = parts.last() else {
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
            || thought.is_some_and(|t| t.is_empty() || nods(t) || t == ["so"] || judges(t))
    };
    // "no, we keep it?"
    let denied = parts.len() > 1 && matches!(parts[0].join(" ").as_str(), "no" | "nein" | "nee");
    let turned = |skip: &[&str]| behind(after_words(&all, skip), &TURNS).is_some();
    nods(last)
        || nods(tail)
        || is_tag(tail)
        || tagged
        || denied
        || parts.iter().any(asked_of_it)
        || turned(&[LEAD_INS])
        || turned(&[LEAD_INS, YES_OR_NO])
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
            // limits it, doubts it or turns it round
            "but what about the deposit?",
            "unless it rains?",
            "only if he pays?",
            "except on Sundays?",
            "if the rent stays?",
            "and if it rains?",
            "what if it rains?",
            "or should we wait?",
            "yes, but only if he pays?",
            "no, we keep it?",
            "aber wann kommt die Rechnung?",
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
            "?",
            "",
        ] {
            assert!(!asks_for_a_nod(q), "{q}");
        }
    }
}
