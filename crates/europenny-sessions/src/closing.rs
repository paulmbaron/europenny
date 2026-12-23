//! A closing question in the same sentence as what it follows: "yes to all
//! - what makes it live?". Pure decisions on the text.
//!
//! Strict on both sides, as a wrong cut would make half a question a quote:
//! the part before must open like an answer or a statement, the part after
//! like a question. Anything else stays one question, and a question that may
//! set a condition takes what stands before it with it ([`limits`]).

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
/// Question words that open a clause after a statement too ("we take B,
/// which is cheaper"): after a comma they need a verb behind them.
const RELATIVE: &str = " when where was wie wer wen wem wo wohin woher womit wofuer how ";
const NEVER_AFTER_COMMA: &str = " which who whom whose welche welcher welches welchen welchem ";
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

/// True when the closing question may limit what stands before it ("yes, can
/// we do it only if he pays?"): then nothing is cut off, also where "if"
/// only means "whether".
pub(crate) fn limits(question: &str) -> bool {
    question.split(' ').any(|w| among(LIMITS, &plain(w)))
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
fn asks(words: &[String], comma: bool, after_answer: bool) -> bool {
    let Some(first) = words.first() else {
        return false;
    };
    let verb_next = words.get(1).is_some_and(|w| among(VERBS, w));
    let clause = comma
        && !after_answer
        && (among(NEVER_AFTER_COMMA, first) || among(RELATIVE, first) && !verb_next);
    (among(QUESTION_WORDS, first) && !clause)
        || (among(VERBS, first) && !among(QUESTION_WORDS, first) && words.len() > 2)
}

/// Where the closing question of the sentence `words` begins, when a comma,
/// a colon, a dash or a line break (`breaks(i)`: before word `i`) sets it
/// off from an answer or a statement: the number of words of that part and
/// the index of the question's first word. The first place a question
/// begins decides.
pub(crate) fn closing_question(
    words: &[&str],
    breaks: impl Fn(usize) -> bool,
) -> Option<(usize, usize)> {
    let dash = |w: &str| matches!(w, "-" | "--" | "\u{2013}" | "\u{2014}");
    let answer = words.first().is_some_and(|w| among(ANSWERS, &plain(w)));
    let at = (1..words.len()).find(|&i| {
        let prev = words[i - 1];
        let comma = prev.ends_with(',');
        (comma || prev.ends_with(':') || dash(prev) || breaks(i))
            && !dash(words[i])
            && asks(&plain_words(&words[i..]), comma, answer)
    })?;
    let mut end = at;
    while end > 0 && dash(words[end - 1]) {
        end -= 1;
    }
    states(&plain_words(&words[..end])).then_some((end, at))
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
            ("ok", ", ", "which one is cheaper?"),
            ("we keep the car", ", ", "what does the insurance cost?"),
            ("Keep the car", ": ", "is the insurance paid?"),
            (
                "No, not this year",
                " \u{2013} ",
                "can't we wait until May?",
            ),
            ("ja, machen wir so", " - ", "wann ist der Termin?"),
            ("Wir kündigen", ", ", "können wir das online machen?"),
            ("ich nehme B", ", ", "was kostet das?"),
            ("approved", " - ", "when is it live?"),
            ("sounds good", ", ", "what comes next?"),
            ("do it", " - ", "how long does it take?"),
            (
                "yes, but only if the rent stays",
                " - ",
                "what does it cost?",
            ),
        ] {
            let (h, q) = cut(&format!("{head}{sep}{question}")).unwrap_or_else(|| panic!("{head}"));
            assert_eq!(h.trim_end_matches([',', ':']), head);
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
        ] {
            assert_eq!(cut(text), None, "{text}");
        }
        assert!(limits("is that fine, If he pays?") && !limits("what does it cost?"));
    }
}
