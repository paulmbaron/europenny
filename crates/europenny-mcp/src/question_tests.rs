//! A fixed set of questions against a synthetic household: papers with
//! index entries, sheets, chats, repositories, a page, projects, decisions
//! and files only the disk knows. German, English, mixed, compounds, typos,
//! requests for a repository, and matters that are not there. It measures
//! where the right item comes, and holds a floor under it.

use serde_json::{Map, Value, json};

use crate::context::{BankCache, Ctx, ServerRun, Settings};
use crate::tools::call_tool;

const NOW: &str = "2026-12-20T12:00:00.000Z";

pub(crate) struct Household {
    _tmp: tempfile::TempDir,
    root: std::path::PathBuf,
    settings: Settings,
    cache: BankCache,
    run: ServerRun,
}

/// path, kind, title, summary
const PAPERS: [(&str, &str, &str, &str); 24] = [
    (
        "wohnen/MIETVERTRAG-2024.md",
        "contract",
        "Mietvertrag Lindenweg 4",
        "Kaltmiete, Nebenkosten, Kaution von drei Monatsmieten, Kündigungsfrist drei Monate.",
    ),
    (
        "wohnen/UMZUG-PLAN.md",
        "plan",
        "Umzug im März",
        "Kartons, Transporter, Helfer und die Übergabe der Schlüssel.",
    ),
    (
        "wohnen/NEBENKOSTEN-2025.md",
        "ledger",
        "Nebenkostenabrechnung 2025",
        "Heizung, Wasser und Müll mit der Nachzahlung an die Hausverwaltung.",
    ),
    (
        "wohnen/STROM.md",
        "note",
        "Stromanbieter",
        "Tarifvergleich, Abschlag und Zählerstände.",
    ),
    (
        "auto/CAR-LEDGER.md",
        "ledger",
        "Car ledger",
        "Leased estate car: mileage, tyres, service dates and the return.",
    ),
    (
        "auto/WINTERREIFEN.md",
        "note",
        "Winterreifen",
        "Angebote von drei Werkstätten im Vergleich.",
    ),
    (
        "steuer/STEUER-2025.md",
        "ledger",
        "Steuererklärung 2025",
        "Belege, Werbungskosten und Pendlerpauschale.",
    ),
    (
        "steuer/HOMEOFFICE.md",
        "note",
        "Home office days",
        "Days worked at home per month, for the flat rate.",
    ),
    (
        "karriere/LEBENSLAUF.md",
        "note",
        "Lebenslauf",
        "Tabellarisch, zwei Seiten, Stand Oktober.",
    ),
    (
        "karriere/BEWERBUNGEN.md",
        "ledger",
        "Applications",
        "Where an application went, the interviews and the replies.",
    ),
    (
        "karriere/ZEUGNIS.md",
        "letter",
        "Arbeitszeugnis",
        "Das Zeugnis des letzten Arbeitgebers mit den Formulierungen.",
    ),
    (
        "karriere/GEHALT.md",
        "note",
        "Gehaltsverhandlung",
        "Argumente und Zahlen für das Gespräch.",
    ),
    (
        "gesundheit/ZAHNARZT.md",
        "invoice",
        "Zahnarztrechnung",
        "Krone oben links, Eigenanteil und Erstattung.",
    ),
    (
        "reise/PORTUGAL.md",
        "plan",
        "Two weeks in Portugal",
        "Porto and the Algarve: hotels, flights and a rental car.",
    ),
    (
        "reise/PACKLISTE.md",
        "note",
        "Packliste",
        "Was in den Koffer kommt.",
    ),
    (
        "versicherung/HAUSRAT.md",
        "policy",
        "Hausratversicherung",
        "Deckungssumme, Selbstbehalt und Fahrraddiebstahl.",
    ),
    (
        "versicherung/HAFTPFLICHT.md",
        "policy",
        "Privathaftpflicht",
        "Police für zwei Personen, Deckung und Beitrag.",
    ),
    (
        "kueche/LASAGNE.md",
        "note",
        "Lasagne recipe",
        "Oven at 180 degrees, béchamel and the order of the layers.",
    ),
    (
        "finanzen/DEPOT.md",
        "ledger",
        "Depot",
        "ETF-Sparplan und Verkäufe.",
    ),
    (
        "finanzen/HAUSHALT-2026.md",
        "ledger",
        "Haushaltsbudget 2026",
        "Monatliche Ausgaben nach Gruppen.",
    ),
    (
        "finanzen/KREDIT.md",
        "ledger",
        "Loan overview",
        "Remaining debt, instalments and the interest rate.",
    ),
    (
        "hochzeit/LOCATION.md",
        "note",
        "Wedding venues",
        "Three barns and a vineyard, prices per guest.",
    ),
    (
        "hochzeit/BUDGET.md",
        "ledger",
        "Kosten der Feier",
        "Essen, Musik und Fotograf.",
    ),
    (
        "technik/NAS.md",
        "note",
        "Netzwerkspeicher",
        "Einrichtung, Freigaben und Datensicherung.",
    ),
];

/// Files only a folder entry or nothing describes.
const BARE: [&str; 9] = [
    "wohnen/fotos/balkon-blumenkasten.jpg",
    "wohnen/fotos/keller-feuchtigkeit.jpg",
    "wohnen/fotos/kueche-vorher.jpg",
    "technik/router-handbuch.pdf",
    "auto/bilder/kratzer-stossstange.jpg",
    "steuer/belege/schreibtisch-quittung.pdf",
    "steuer/belege/monitor-quittung.pdf",
    "gesundheit/brillenrezept.pdf",
    "reise/bordkarte-lissabon.pdf",
];

/// `W path`: a file tool wrote it. `C command`. `R path`: read. `P title`: a
/// page published.
type Turn = (&'static str, &'static [&'static str]);

/// id, day, folder, turns
const CHATS: [(&str, u32, &str, &[Turn]); 12] = [
    (
        "aa10garden",
        18,
        "code/garden-planner",
        &[
            (
                "The beds should show when they need water again.",
                &[
                    "W code/garden-planner/src/beds.rs",
                    "W code/garden-planner/src/main.rs",
                ],
            ),
            (
                "Write down how the watering plan works.",
                &["W code/garden-planner/docs/watering.md"],
            ),
            (
                "Now the tests, and fix the config for the build.",
                &[
                    "W code/garden-planner/Cargo.toml",
                    "W code/garden-planner/src/tests.rs",
                ],
            ),
        ],
    ),
    (
        "bb20chess",
        19,
        "code/chess-trainer",
        &[
            (
                "Turn my last games into puzzles with a board to click on.",
                &[
                    "W code/chess-trainer/src/puzzles.ts",
                    "W code/chess-trainer/README.md",
                ],
            ),
            (
                "The knight moves wrong.",
                &["W code/chess-trainer/src/moves.ts"],
            ),
        ],
    ),
    (
        "cc30heat",
        17,
        "work/rechner",
        &[
            (
                "Build me a calculator for what a heat pump would cost us.",
                &[],
            ),
            ("Go on.", &["W work/rechner/waermepumpe.xlsx"]),
        ],
    ),
    (
        "dd40wedding",
        19,
        "work/feier",
        &[
            (
                "Collect everybody we want to invite in a table.",
                &["W work/feier/gaesteliste.csv"],
            ),
            (
                "Draw who sits where, as a picture.",
                &["C python draw.py --tables 9"],
            ),
            (
                "Make a page that compares the rings.",
                &["P Ring comparison"],
            ),
        ],
    ),
    (
        "ee50long",
        20,
        "work/setup",
        &[
            (
                "First look at my cv, it needs a new layout.",
                &["R data/karriere/LEBENSLAUF.md"],
            ),
            (
                "Next topic: the shell is slow at the start.",
                &["W work/setup/profile.toml"],
            ),
            ("Which plugins load at all?", &["W work/setup/plugins.yaml"]),
            (
                "Move the notes of the doctor there as well.",
                &["W work/setup/health-notes.md"],
            ),
            ("What was the name of the repo with the photos again?", &[]),
            (
                "Never mind, look at the ledger of the car.",
                &["R data/auto/CAR-LEDGER.md"],
            ),
        ],
    ),
    (
        "ff60photo",
        15,
        "code/photo-sorter",
        &[
            (
                "Sort the pictures of the camera by day and place.",
                &["W code/photo-sorter/src/exif.py", "C git status"],
            ),
            (
                "Duplicates should go to a folder of their own.",
                &["W code/photo-sorter/src/dupes.py"],
            ),
        ],
    ),
    (
        "gg70keys",
        14,
        "code/keyboard-firmware",
        &[(
            "The left thumb should be space when tapped and a layer when held.",
            &["W code/keyboard-firmware/keymap.c"],
        )],
    ),
    (
        "hh80letter",
        16,
        "work/briefe",
        &[
            (
                "Schreib der Hausverwaltung wegen der Feuchtigkeit im Keller.",
                &["W work/briefe/maengelanzeige.docx"],
            ),
            (
                "Und eine Kündigung für das Fitnessstudio.",
                &["W work/briefe/kuendigung-studio.docx"],
            ),
        ],
    ),
    (
        "ii90scout",
        13,
        "work/sofa",
        &[(
            "Find a sofa with a sleeping function under 1500 euros.",
            &["W work/sofa/vergleich.md"],
        )],
    ),
    (
        "jj11print",
        12,
        "work/druck",
        &[(
            "Design a bracket for the shelf so I can print it.",
            &["C python bracket.py > out/log.txt"],
        )],
    ),
    (
        "kk12site",
        11,
        "code/recipe-site",
        &[
            (
                "The recipes should be searchable by ingredient.",
                &[
                    "W code/recipe-site/index.html",
                    "W code/recipe-site/search.js",
                ],
            ),
            ("Publish it.", &["P Kochbuch"]),
        ],
    ),
    (
        "ll13misc",
        10,
        "work/misc",
        &[
            ("What does the word serendipity mean?", &[]),
            ("Wie lange kocht ein Ei?", &[]),
            ("Please explain how a mortgage works.", &[]),
        ],
    ),
];

/// Written by a script no chat names.
const ON_DISK: [&str; 4] = [
    "work/feier/tischordnung-skizze.png",
    "work/druck/regalhalter-v2.stl",
    "work/druck/regalhalter-vorschau.png",
    "work/sofa/wohnzimmer-grundriss.png",
];

/// The first query, a second wording, and what the answer must name; empty
/// when there is no such matter.
const QUESTIONS: [(&str, &str, &str); 60] = [
    // The words are there.
    (
        "Mietvertrag Kaution",
        "lease deposit",
        "MIETVERTRAG-2024.md",
    ),
    ("Umzug Transporter", "moving van", "UMZUG-PLAN.md"),
    ("car ledger mileage", "Kilometerstand Auto", "CAR-LEDGER.md"),
    ("chess puzzles", "Schach Aufgaben", "code/chess-trainer"),
    ("watering plan", "Bewässerung", "watering.md"),
    ("Gehaltsverhandlung", "salary negotiation", "GEHALT.md"),
    // Some words differ.
    (
        "Mietvertrag Wohnung",
        "Mietvertrag lease",
        "MIETVERTRAG-2024.md",
    ),
    (
        "Nebenkosten Abrechnung Vermieter",
        "Nebenkostenabrechnung utilities",
        "NEBENKOSTEN-2025.md",
    ),
    (
        "Steuererklärung Unterlagen",
        "tax return Belege",
        "STEUER-2025.md",
    ),
    ("recipe lasagna oven", "Lasagne Rezept", "LASAGNE.md"),
    (
        "Portugal Urlaub Hotels",
        "Portugal holiday hotels",
        "PORTUGAL.md",
    ),
    (
        "Zeugnis Arbeitgeber alt",
        "Arbeitszeugnis reference letter",
        "ZEUGNIS.md",
    ),
    ("list of applications", "Bewerbungen", "BEWERBUNGEN.md"),
    ("wedding venue barn", "Hochzeit Location", "LOCATION.md"),
    (
        "Fahrrad gestohlen Versicherung",
        "Hausratversicherung bicycle",
        "HAUSRAT.md",
    ),
    ("Kredit Restschuld", "loan remaining debt", "KREDIT.md"),
    ("electricity tariff", "Strom Tarif", "STROM.md"),
    (
        "Haushaltsbuch Ausgaben",
        "household budget",
        "HAUSHALT-2026.md",
    ),
    ("ETF savings plan", "Sparplan Depot", "DEPOT.md"),
    ("NAS backup", "Datensicherung", "technik/NAS.md"),
    ("dentist crown invoice", "Zahnarzt Krone", "ZAHNARZT.md"),
    (
        "winter tyres offers",
        "Winterreifen Angebote",
        "WINTERREIFEN.md",
    ),
    ("Homeoffice Tage", "home office days", "HOMEOFFICE.md"),
    ("resume", "Lebenslauf CV", "LEBENSLAUF.md"),
    // What a chat made.
    ("guest list", "Gästeliste", "gaesteliste.csv"),
    (
        "heat pump calculator",
        "Wärmepumpe Rechner",
        "waermepumpe.xlsx",
    ),
    (
        "Brief Hausverwaltung Keller",
        "letter damp cellar",
        "maengelanzeige.docx",
    ),
    (
        "Kündigung Fitnessstudio",
        "gym cancellation",
        "kuendigung-studio.docx",
    ),
    ("Sofa Vergleich", "sofa comparison", "sofa/vergleich.md"),
    (
        "ring comparison page",
        "Ringe Vergleich Seite",
        "https://example.org/p/dd40wedding",
    ),
    (
        "Kochbuch Seite",
        "recipe site page",
        "https://example.org/p/kk12site",
    ),
    ("shell profile slow", "Terminal langsam", "work/setup"),
    ("Mängelanzeige", "defect notice", "maengelanzeige.docx"),
    // Repositories and folders.
    ("garden planner repo", "Garten Repo", "code/garden-planner"),
    ("chess repo", "Schach Projekt", "code/chess-trainer"),
    ("repo photos", "Fotos sortieren repo", "code/photo-sorter"),
    (
        "Tastatur Firmware Projekt",
        "keyboard repo",
        "code/keyboard-firmware",
    ),
    ("Repo Rezepte", "recipe repository", "code/recipe-site"),
    ("Ordner Hochzeit Feier", "wedding folder", "work/feier"),
    ("Projekt Garten", "garden project", "code/garden-planner"),
    // Only the disk knows them.
    (
        "Tischordnung",
        "seating plan sketch Skizze",
        "tischordnung-skizze.png",
    ),
    (
        "Regalhalter",
        "shelf bracket regalhalter",
        "regalhalter-v2.stl",
    ),
    (
        "Grundriss Wohnzimmer",
        "floor plan",
        "wohnzimmer-grundriss.png",
    ),
    ("Router Handbuch", "router manual", "router-handbuch.pdf"),
    (
        "Kratzer Stoßstange",
        "scratch bumper",
        "kratzer-stossstange.jpg",
    ),
    (
        "Quittung Schreibtisch",
        "desk receipt",
        "schreibtisch-quittung.pdf",
    ),
    (
        "Brille Rezept",
        "glasses prescription Brillenrezept",
        "brillenrezept.pdf",
    ),
    (
        "Bordkarte",
        "boarding pass Lissabon",
        "bordkarte-lissabon.pdf",
    ),
    // Typos and facts and decisions.
    (
        "Hausratversicherng Selbstbehalt",
        "contents insurance deductible",
        "HAUSRAT.md",
    ),
    (
        "Steuererklaerung 2025 Pendlerpauschle",
        "commuter allowance",
        "STEUER-2025.md",
    ),
    (
        "Mitgliedschaft Studio",
        "gym membership",
        "2025-09-20-beispiel-studio",
    ),
    ("decision honeymoon", "Flitterwochen", "flitterwochen"),
    // No such matter.
    ("Bootsführerschein", "boating licence", ""),
    ("Hundesteuer", "dog tax", ""),
    ("divorce papers", "Scheidung", ""),
    ("Solaranlage Dach", "solar panels roof", ""),
    ("Patent application", "Patentanmeldung", ""),
    ("violin lessons", "Geigenunterricht", ""),
    ("Kindergarten Anmeldung", "nursery registration", ""),
    ("crypto wallet", "Kryptowährung", ""),
];

impl Household {
    pub(crate) fn new() -> Household {
        let tmp = crate::context::testutil::link_free_tempdir();
        let root = tmp.path().to_path_buf();
        let data = root.join("data");
        std::fs::create_dir_all(&data).unwrap();
        europenny_intake::Folders::set_up_new(&data).unwrap();
        let mut settings = Settings::new(&data);
        settings.db_path = root.join("missing.db");
        let h = Household {
            _tmp: tmp,
            root,
            settings,
            cache: BankCache::new(),
            run: ServerRun::new(),
        };
        let toml = data.join("_europenny/europenny.toml");
        let mut text = std::fs::read_to_string(&toml).unwrap();
        text += &format!(
            "\n[sessions]\nroots = [\"{}\"]\n",
            h.path("client/projects")
        );
        std::fs::write(&toml, text).unwrap();
        for (path, kind, title, summary) in PAPERS {
            h.file(&format!("data/{path}"), &format!("# {title}\n"));
            h.entry(path, kind, title, summary, "full");
        }
        for f in BARE.iter().map(|f| format!("data/{f}")) {
            h.file(&f, "x");
        }
        h.entry(
            "wohnen/fotos/",
            "photos",
            "Photos of the flat",
            "Pictures taken before moving in.",
            "pointer",
        );
        h.file(
            &format!(
                "data/vertraege/{}/2025-09-20-beispiel-studio.md",
                h.settings.sheets_dir
            ),
            "---\nid: 2025-09-20-beispiel-studio\ntitle: Gym membership\nvault: vertraege\ntype: contract\nsubject: gym-beispiel\ncounterparty: Beispiel Studio GmbH\ndoc_date: 2025-09-20\nsource: mail:synthetic\nread: {extent: full, deadlines: checked}\nstatus: open\nreviewed: true\nfacts:\n  - {key: monthly_fee, value: 49.90, unit: EUR, level: document}\n---\nMitgliedschaft mit Kurszugang.\n",
        );
        for r in [
            "garden-planner",
            "chess-trainer",
            "photo-sorter",
            "keyboard-firmware",
            "recipe-site",
        ] {
            std::fs::create_dir_all(h.root.join("code").join(r).join(".git")).unwrap();
        }
        for f in ON_DISK {
            h.file(f, "x");
        }
        for (id, day, folder, turns) in CHATS {
            h.chat(id, day, folder, turns);
        }
        europenny_sessions::sweep(&data, NOW, false).unwrap();
        h.decide(
            "ll13misc",
            "reise",
            "flitterwochen",
            "Wir fahren nach der Feier nach Island.",
        );
        let garden = h.path("code/garden-planner");
        h.ok(
            "project_set",
            json!({"action": "create", "slug": "garten", "title": "Garten neu anlegen",
                "goal": "Beete, Wege und Wasser bis Mai.", "where": [garden],
                "session": "aa10garden", "quote": "Write down how the watering plan works.",
                "position": 2}),
        );
        h
    }

    fn path(&self, p: &str) -> String {
        self.root.join(p).to_string_lossy().replace('\\', "/")
    }

    fn file(&self, p: &str, text: &str) {
        let f = self.root.join(p);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, text).unwrap();
    }

    fn ctx(&self) -> Ctx<'_> {
        Ctx {
            settings: &self.settings,
            today: chrono::NaiveDate::from_ymd_opt(2026, 12, 20).unwrap(),
            now: "2026-12-20T12:00:00Z".into(),
            cache: &self.cache,
            run: &self.run,
        }
    }

    fn try_call(&self, name: &str, v: Value) -> Result<String, String> {
        let map: Map<String, Value> = v.as_object().cloned().unwrap_or_default();
        let out = call_tool(&self.ctx(), name, Some(&map));
        if out.is_error {
            Err(out.text)
        } else {
            Ok(out.text)
        }
    }

    pub(crate) fn ok(&self, name: &str, v: Value) -> String {
        self.try_call(name, v)
            .unwrap_or_else(|e| panic!("{name}: {e}"))
    }

    fn entry(&self, path: &str, kind: &str, title: &str, summary: &str, extent: &str) {
        let v = self.ok("index_stat", json!({"path": path, "format": "json"}));
        let v: Value = serde_json::from_str(&v).unwrap();
        let sha = v["source_sha256"].as_str().unwrap();
        let checked = if extent == "full" {
            "checked"
        } else {
            "not_checked"
        };
        self.ok(
            "index_write",
            json!({"draft": format!(
                "---\npath: {path}\nsource_sha256: {sha}\nread: {{extent: {extent}, deadlines: {checked}}}\nkind: {kind}\ntitle: {title}\nsummary: \"{summary}\"\ngenerated_by: synthetic\n---\n"
            )}),
        );
    }

    fn chat(&self, id: &str, day: u32, folder: &str, turns: &[Turn]) {
        let cwd = self.path(folder);
        std::fs::create_dir_all(&cwd).unwrap();
        let mut s = String::new();
        let mut minute = 0;
        let mut at = || {
            minute += 1;
            format!("2026-12-{day:02}T09:{minute:02}:00Z")
        };
        let mut line = |v: Value| {
            s += &v.to_string();
            s.push('\n');
        };
        let used = |name: &str, input: Value, ts: String| {
            json!({"type": "assistant", "timestamp": ts, "isSidechain": false, "cwd": cwd,
                "message": {"role": "assistant", "content": [
                    {"type": "tool_use", "id": "t1", "name": name, "input": input}]}})
        };
        for (text, acts) in turns {
            line(
                json!({"type": "user", "timestamp": at(), "isSidechain": false, "cwd": cwd,
                "origin": {"kind": "human", "promptSource": "typed"},
                "message": {"role": "user", "content": text}}),
            );
            line(used("Bash", json!({"command": "git status"}), at()));
            for act in *acts {
                let (what, arg) = act.split_once(' ').unwrap();
                match what {
                    "W" => {
                        if !self.root.join(arg).exists() {
                            self.file(arg, "x");
                        }
                        line(used(
                            "Write",
                            json!({"file_path": self.path(arg), "content": "x"}),
                            at(),
                        ));
                    }
                    "R" => line(used("Read", json!({"file_path": self.path(arg)}), at())),
                    "C" => line(used("Bash", json!({"command": arg}), at())),
                    _ => {
                        line(used(
                            "mcp__pages__publish_version",
                            json!({"title": arg}),
                            at(),
                        ));
                        line(
                            json!({"type": "user", "timestamp": at(), "isSidechain": false, "cwd": cwd,
                            "message": {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1",
                                "content": [{"type": "text", "text": format!("at https://example.org/p/{id}")}]}]}}),
                        );
                    }
                }
            }
        }
        let t = self.root.join(format!("client/projects/p/{id}.jsonl"));
        std::fs::create_dir_all(t.parent().unwrap()).unwrap();
        std::fs::write(&t, s).unwrap();
        self.mark(id);
    }

    fn mark(&self, id: &str) {
        let t = self.root.join(format!("client/projects/p/{id}.jsonl"));
        let input = json!({"session_id": id, "transcript_path": t}).to_string();
        europenny_sessions::mark(&self.settings.data_dir, input.as_bytes(), NOW, false).unwrap();
    }

    /// One more message in the chat, recorded as a decision.
    fn decide(&self, id: &str, area: &str, topic: &str, quote: &str) {
        use std::io::Write as _;
        let t = self.root.join(format!("client/projects/p/{id}.jsonl"));
        let mut f = std::fs::OpenOptions::new().append(true).open(t).unwrap();
        let line = json!({"type": "user", "timestamp": "2026-12-20T10:00:00Z", "isSidechain": false,
            "origin": {"kind": "human", "promptSource": "typed"},
            "message": {"role": "user", "content": quote}});
        writeln!(f, "{line}").unwrap();
        europenny_sessions::sweep(&self.settings.data_dir, NOW, false).unwrap();
        let d = self.ok("session_digest", json!({"session": id, "format": "json"}));
        let v: Value = serde_json::from_str(&d).unwrap();
        self.ok(
            "session_note",
            json!({"session": id, "stamp": v["stamp"], "resolutions": [
                {"area": area, "kind": "decision", "topic": topic, "text": "Where they go.",
                    "quote": quote, "position": 4}]}),
        );
    }

    /// The answers of `tools` to `wordings`: in one call where the tool
    /// takes several, else one call each.
    fn asked(&self, tool: &str, wordings: &[&str]) -> Vec<String> {
        if let [one] = wordings {
            return vec![self.ok(tool, json!({"query": one}))];
        }
        match self.try_call(tool, json!({"queries": wordings})) {
            Ok(t) => vec![t],
            Err(_) => wordings
                .iter()
                .map(|w| self.ok(tool, json!({"query": w})))
                .collect(),
        }
    }
}

const KINDS: [&str; 15] = [
    "sheet", "index", "payee", "project", "decision", "chat", "repo", "folder", "link", "page",
    "file", "paper", "worktree", "on disk", "pasted",
];

/// The hits of a text answer: a line that starts with a kind, with the
/// indented lines below it.
fn hits(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for l in text.lines() {
        if KINDS
            .iter()
            .any(|k| l.strip_prefix(k).is_some_and(|r| r.starts_with([' ', ','])))
        {
            out.push(l.to_string());
        } else if l.starts_with("  ")
            && let Some(last) = out.last_mut()
        {
            last.push('\n');
            last.push_str(l);
        }
    }
    out
}

/// Where the answer comes first over several texts, from 1.
fn place(texts: &[String], want: &str) -> Option<usize> {
    texts
        .iter()
        .filter_map(|t| {
            hits(t).iter().position(|h| {
                h.find(want).is_some_and(|i| {
                    // A folder is named itself, not only a file in it.
                    want.contains('.')
                        || want.starts_with("20")
                        || !h[i + want.len()..].starts_with('/')
                })
            })
        })
        .min()
        .map(|i| i + 1)
}

#[test]
fn the_right_item_comes_first_or_among_the_first_five() {
    let h = Household::new();
    let mut report = String::new();
    let mut score = std::collections::BTreeMap::new();
    for (name, both, two) in [
        ("search, first query", false, false),
        ("search, two wordings", false, true),
        ("search and recent_work, first query", true, false),
        ("search and recent_work, two wordings", true, true),
    ] {
        let (mut first, mut five, mut asked, mut wrong, mut none) = (0, 0, 0, 0, 0);
        for (q, t, want) in QUESTIONS {
            let words: Vec<&str> = if two { vec![q, t] } else { vec![q] };
            let mut texts = h.asked("search", &words);
            if both {
                texts.extend(h.asked("recent_work", &words));
            }
            if want.is_empty() {
                none += 1;
                // What stands before "nearest" claims to be the answer.
                let claimed = texts
                    .iter()
                    .any(|t| !hits(t.split("\nnearest").next().unwrap_or(t)).is_empty());
                if claimed {
                    wrong += 1;
                    report += &format!("  [{name}] claimed for {q}\n");
                }
                continue;
            }
            asked += 1;
            let at = place(&texts, want);
            first += usize::from(at == Some(1));
            five += usize::from(at.is_some_and(|i| i <= 5));
            if at.is_none_or(|i| i > 5) {
                report += &format!("  [{name}] {q} | {want}: {at:?}\n");
            }
        }
        eprintln!(
            "{name}: first {first}/{asked}, first five {five}/{asked}; claimed without an answer {wrong}/{none}"
        );
        score.insert(name, (first, five, wrong));
    }
    eprintln!("{report}");
    // A floor, a little under what was measured: 46 and 50 of 52.
    let five = |name: &str| score[name].1;
    assert!(five("search, first query") >= 45, "{report}");
    assert!(five("search, two wordings") >= 49, "{report}");
    assert!(score.values().all(|s| s.2 == 0), "{report}");
}
