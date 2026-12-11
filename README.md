# Quire – Newsletter-Reader (Tauri, Rust)

## Starten (Windows / Mac / Linux)
1. Rust installieren (Windows: zusätzlich „Visual Studio Build Tools“ mit C++).
2. `cargo install tauri-cli --version "^2" --locked` (einmalig)
3. Im Projektordner: `cargo tauri dev`
4. Beim ersten Start Google-Client-ID und -Secret eintragen (Secret nie weitergeben).

## Besser aussortieren
- **Absender prüfen**: pro Absender „Newsletter“ / „Kein Newsletter“. Gilt für alle Mails des Absenders.
- **Neu einordnen** (links unten): sortiert die letzten 30 Tage mit dem aktuellen Scanner neu.
- **Export für Auswertung**: schreibt `quire-export-….json` in Downloads (Absender, Betreffs, Erkennungsmerkmale, deine Entscheidungen; keine Mailtexte).
- Auswertung: `cargo run -p quire-core --example eval -- quire-export-….json`
  zeigt Trefferquote, Fehlentscheidungen und was in „Zu prüfen“ landet. Danach Schwellen in `crates/quire-core/src/scanner.rs` anpassen.

## Tests
`cargo test -p quire-core`
