# OnlyClean

Pulizia automatica di file temporanei e cache per Windows 10 1607+, Windows 11 e Windows Server 2016–2025 (x64).

> Stato: **fasi 1–2** — modello, motore di pulizia e riga di comando. Servizio, icona nel tray, interfaccia, pulizia del registro e installer MSI arrivano nelle fasi successive (vedi [docs/ROADMAP.md](docs/ROADMAP.md)).

## Struttura

| Crate | Ruolo |
|---|---|
| `crates/core` (`onlyclean-core`) | Livelli, categorie integrate, regole personalizzate, configurazione TOML, report. Nessun I/O di sistema. |
| `crates/engine` (`onlyclean-engine`) | Profili utente, espansione `%VAR%` e `*`, protezione dei percorsi, scansione e pulizia. |
| `crates/cli` (`onlyclean`) | Riga di comando: anteprima, pulizia, elenco categorie, configurazione. |

## Livelli

| Livello | Cosa aggiunge |
|---|---|
| `light` | Temp utente e di Windows (> 24 h), miniature |
| `standard` (predefinito) | Cache Internet, Edge/Chrome/Firefox, shader DirectX, segnalazione errori, Ottimizzazione recapito, log di sistema > 30 giorni |
| `deep` | Download di Windows Update > 10 giorni, dump di arresti, cestino |

`prefetch` non è mai attivo per livello: solo se abilitato a mano. Ogni categoria si può forzare in `[providers]`.

## Uso

```powershell
onlyclean scan -v                       # anteprima: niente viene eliminato
onlyclean scan --level deep --json      # anteprima in JSON
onlyclean clean                         # mostra l'anteprima e chiede conferma
onlyclean clean --yes --users all       # tutti i profili (da amministratore)
onlyclean clean --only user_temp,thumbnails
onlyclean providers                     # categorie e stato
onlyclean config init | show | path | check <file>
```

Codici di uscita: `0` ok, `1` completato con errori, `2` errore di avvio/configurazione.

## Configurazione

`%ProgramData%\OnlyClean\config.toml` (oppure `--config`):

```toml
level = "standard"
schedule_locked_on_reboot = false   # file in uso: elimina al riavvio invece di saltarli

[providers]
recycle_bin = true                  # forza una categoria on/off

[triggers]                          # usati dal servizio (fase 3)
on_boot = true
on_logon = false
interval_hours = 24
low_disk_free_percent = 10

[[custom_rule]]
name = "Download vecchi"
path = '%USERPROFILE%\Downloads'    # %VAR% e segmenti * ammessi
include = ["*.zip", "*.msi", "*.iso"]
exclude = ["importante"]
min_age_days = 60
min_size_kb = 0
recursive = true
remove_empty_dirs = false
action = "recycle_bin"              # delete | recycle_bin | report_only (predefinito)
```

Un percorso con `%USERPROFILE%`, `%LOCALAPPDATA%`, `%APPDATA%`, `%TEMP%` o `%USERSID%` viene applicato a ogni profilo utente.

## Sicurezza

Regole nel codice, non modificabili dalla configurazione:

- mai la radice di un disco, `C:\Windows`, `C:\Users`, `ProgramData`, un profilo utente, `AppData\Local|Roaming`, Documenti/Desktop/Immagini…, né una cartella che li contiene;
- mai dentro `System32`, `SysWOW64`, `WinSxS`, `Installer`, `servicing`, `Program Files`, OneDrive/Dropbox/Google Drive;
- le radici vengono canonicalizzate (una junction verso un'area protetta viene rifiutata);
- symlink, junction e segnaposto cloud non vengono mai seguiti né eliminati;
- file in uso saltati (o eliminati al riavvio, se scelto);
- l'età di un file è la più recente tra creazione e modifica.

## Sviluppo

Richiede Rust stabile (vedi `rust-toolchain.toml`) con toolchain MSVC.

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p onlyclean-cli
```
