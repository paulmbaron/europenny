//! A closing question in the same sentence as what it follows: "yes to all
//! - what makes it live?". Pure decisions on the text.
//!
//! Strict on both sides, as a wrong cut would make half a question a quote:
//! the part before must open like an answer or a statement, the part after
//! like a question. Anything else stays one question.
//!
//! What a question of its own means for the statement before it is not
//! judged here: that is for the session that notes it.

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

    /// A long list of numbers is not read to its end at each of them.
    #[test]
    fn a_question_is_looked_for_only_so_far() {
        assert!(opens_a_question("can you add it?"));
        assert!(!opens_a_question("can you add it. or not?"));
        let far = format!("is {}?", "it so ".repeat(QUESTION_WORDS_MOST).trim_end());
        assert!(!opens_a_question(&far));
    }
}
