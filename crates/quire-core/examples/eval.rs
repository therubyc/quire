//! Auswertung der Erkennung gegen deine eigenen Entscheidungen.
//!
//!   cargo run -p quire-core --example eval -- quire-export.json
//!
//! Liest den Export aus der App („Export für Auswertung“), ordnet jeden Absender
//! mit der aktuellen Erkennung neu ein und vergleicht mit deinem „ja/nein“.

use chrono::{TimeZone, Utc};
use quire_core::scanner::{self, Mail, SenderMemory, TextStats, Verdict};
use serde_json::Value;
use std::collections::HashMap;

fn main() {
    let path = std::env::args().nth(1).expect("Aufruf: eval <quire-export.json>");
    let data: Value = serde_json::from_str(&std::fs::read_to_string(&path).expect("Datei nicht lesbar")).expect("kein JSON");
    let senders = data.as_array().expect("Liste erwartet");

    let (mut ok, mut wrong, mut unlabeled) = (0, 0, 0);
    let mut matrix: HashMap<(String, String), usize> = HashMap::new();
    let mut misses: Vec<String> = vec![];

    for s in senders {
        let addr = s["addr"].as_str().unwrap_or("").to_string();
        let f = &s["feat"];
        let mut headers = HashMap::new();
        if f["lu"].as_bool().unwrap_or(false) { headers.insert("list-unsubscribe".to_string(), "x".to_string()); }
        if f["post"].as_bool().unwrap_or(false) { headers.insert("list-unsubscribe-post".to_string(), "x".to_string()); }
        if let Some(l) = f["list_id"].as_str() { headers.insert("list-id".to_string(), l.to_string()); }
        if let Some(p) = f["precedence"].as_str() { headers.insert("precedence".to_string(), p.to_string()); }
        let stats = (!f["stats"].is_null()).then(|| TextStats {
            words: f["stats"]["words"].as_u64().unwrap_or(0) as usize,
            links: f["stats"]["links"].as_u64().unwrap_or(0) as usize,
            promo: f["stats"]["promo"].as_u64().unwrap_or(0) as usize,
        });
        let subjects: Vec<&str> = s["subjects"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
        let mail = Mail {
            id: addr.clone(),
            sender: addr.clone(),
            name: s["name"].as_str().unwrap_or("").to_string(),
            subject: subjects.first().copied().unwrap_or("").to_string(),
            headers,
            labels: f["labels"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default(),
            received: Utc::now(),
            stats,
        };
        let mut mem = SenderMemory::default();
        mem.history.insert(addr.clone(), s["dates"].as_array().map(|a| a.iter().filter_map(|t| t.as_i64()).filter_map(|t| Utc.timestamp_opt(t, 0).single()).collect()).unwrap_or_default());

        // Deine Entscheidung bewusst NICHT einrechnen – wir testen die Erkennung selbst.
        let verdict = if stats.is_some() || scanner::by_headers(&mail, &mem).is_some() {
            scanner::classify(&mail, &mem)
        } else {
            Verdict::ZuPruefen
        };
        let guess = match verdict { Verdict::Stapel => "ja", Verdict::Ignorieren => "nein", Verdict::ZuPruefen => "prüfen" };

        match s["label"].as_str() {
            None => unlabeled += 1,
            Some(label) => {
                *matrix.entry((label.to_string(), guess.to_string())).or_default() += 1;
                if guess == label { ok += 1 } else if guess != "prüfen" { wrong += 1 }
                if guess != label {
                    misses.push(format!("{:<6} wäre {:<6} {} | {}", label, guess, addr, subjects.first().copied().unwrap_or("")));
                }
            }
        }
    }

    println!("Absender gesamt: {}  ·  von dir entschieden: {}  ·  ohne Entscheidung: {}", senders.len(), senders.len() - unlabeled, unlabeled);
    println!("\n             Erkennung sagt:");
    println!("Du sagst   {:>6} {:>6} {:>7}", "ja", "nein", "prüfen");
    for l in ["ja", "nein"] {
        let g = |k: &str| matrix.get(&(l.to_string(), k.to_string())).copied().unwrap_or(0);
        println!("{:<10} {:>6} {:>6} {:>7}", l, g("ja"), g("nein"), g("prüfen"));
    }
    let g = |l: &str, k: &str| matrix.get(&(l.to_string(), k.to_string())).copied().unwrap_or(0);
    let yes_total = g("ja", "ja") + g("ja", "nein") + g("ja", "prüfen");
    let said_yes = g("ja", "ja") + g("nein", "ja");
    println!("\nRichtig: {ok}  ·  Falsch (ja↔nein): {wrong}");
    if said_yes > 0 { println!("Von allem, was in den Stapel käme, ist {:.0}% wirklich Newsletter.", 100.0 * g("ja", "ja") as f64 / said_yes as f64); }
    if yes_total > 0 { println!("Von deinen Newslettern landen {:.0}% direkt im Stapel.", 100.0 * g("ja", "ja") as f64 / yes_total as f64); }
    println!("\nAbweichungen:");
    for m in misses { println!("  {m}"); }
}
