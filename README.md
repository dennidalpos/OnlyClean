# OnlyClean

Pulizia automatica di file temporanei e cache per Windows 10 1607+, Windows 11 e Windows Server 2016–2025 (x64).

> Stato: **0.2.5** — modello, motore di pulizia, riga di comando, servizio Windows, tray con finestra, installer MSI, avanzamento e annullamento delle pulizie, pulizia del registro a richiesta. Gli MSI sono pubblicati nelle release GitHub, non ancora firmati (vedi [CHANGELOG.md](CHANGELOG.md) e [docs/ROADMAP.md](docs/ROADMAP.md)).

## Struttura

| Crate | Ruolo |
|---|---|
| `crates/core` (`onlyclean-core`) | Livelli, categorie integrate, regole personalizzate, configurazione TOML, report. Nessun I/O di sistema. |
| `crates/engine` (`onlyclean-engine`) | Profili utente, espansione `%VAR%` e `*`, protezione dei percorsi, scansione e pulizia. |
| `crates/ipc` (`onlyclean-ipc`) | Protocollo tra servizio e client sulla named pipe `\\.\pipe\OnlyClean`. |
| `crates/registry` (`onlyclean-registry`) | Pulizia del registro a richiesta: scansione, lista bianca delle chiavi, backup e ripristino `.reg`. |
| `crates/service` (`onlyclean-service`) | Servizio Windows (LocalSystem): trigger, pipe, storico, log. |
| `crates/cli` (`onlyclean`) | Riga di comando: anteprima, pulizia, elenco categorie, configurazione, comandi al servizio. |
| `crates/tray` (`onlyclean-tray`) | Icona nell'area di notifica e finestra delle impostazioni (Slint), per utente e senza privilegi. |

## Installazione (MSI)

```powershell
msiexec /i OnlyClean-0.2.5-x64.msi                           # installazione normale (richiede UAC)
msiexec /i OnlyClean-0.2.5-x64.msi /qn LEVEL=light           # silenziosa, per GPO/Intune/SCCM
msiexec /i OnlyClean-0.2.5-x64.msi /qn LAUNCHTRAY=1          # silenziosa, con la tray avviata subito
msiexec /x OnlyClean-0.2.5-x64.msi /qn                       # disinstallazione
```

Il nome del file segue la versione (`OnlyClean-<versione>-x64.msi`): sostituiscilo con quello che hai scaricato o compilato.

L'MSI:
- copia `onlyclean.exe`, `onlyclean-service.exe` e `onlyclean-tray.exe` in `C:\Program Files\OnlyClean` e aggiunge la cartella al `PATH` di sistema;
- avvia la tray a ogni accesso (`HKLM\...\Run`) e subito a fine installazione (interattiva salvo `LAUNCHTRAY=0`; con `/qn` solo con `LAUNCHTRAY=1`), e crea il collegamento **OnlyClean** nel menu Start (apre la finestra);
- installa e avvia il servizio `OnlyClean` (LocalSystem, avvio automatico, riavvio automatico dopo 60 s in caso di arresto anomalo);
- registra l'origine `OnlyClean` nel Registro eventi;
- crea `%ProgramData%\OnlyClean` già con i permessi protetti, prima che il servizio parta;
- `LEVEL` (`light` | `standard` | `deep`, predefinito `standard`) è il livello usato finché non esiste un `config.toml`; viene salvato in `HKLM\SOFTWARE\OnlyClean\DefaultLevel` e mantenuto negli aggiornamenti;
- aggiorna le versioni precedenti senza doppioni; la disinstallazione lascia configurazione, storico e log in `%ProgramData%\OnlyClean`;
- negli aggiornamenti, anche silenziosi come SYSTEM (GPO, Intune, SCCM) con utenti collegati, chiude da sé servizio, tray e CLI in tutte le sessioni; finita l'installazione il servizio riavvia la tray, senza privilegi, nelle sessioni utente aperte (una volta per pacchetto installato).

Requisiti: Windows 10 1607+ / Windows Server 2016+, x64. Se avevi registrato il servizio a mano con `onlyclean-service install`, rimuovilo prima con `onlyclean-service uninstall`.

Per compilare l'MSI (serve l'SDK .NET per WiX v5, installato come strumento locale da `dotnet-tools.json`):

```powershell
pwsh scripts\build-msi.ps1     # -> artifacts\OnlyClean-<versione>-x64.msi
```

Rilascio: con la versione aggiornata in `Cargo.toml` e la sua sezione in `CHANGELOG.md`, `git tag vX.Y.Z` e `git push origin vX.Y.Z` avviano il flusso `Release`, che compila l'MSI e pubblica la release con il file `.sha256` e le note.

WiX è fermo alla v5 di proposito: dalla v6 l'uso richiede di accettare la licenza "Open Source Maintenance Fee".

## Servizio

```powershell
onlyclean-service install      # alternativa all'MSI per lo sviluppo: registra, avvia, crea %ProgramData%\OnlyClean
onlyclean-service uninstall    # da amministratore: ferma e rimuove (lascia configurazione e storico)
onlyclean-service console --data-dir <cartella> [--boot] [--seconds N]   # prova in primo piano
```

- **Trigger** (sezione `[triggers]`): all'avvio di Windows (entro 15 minuti dall'accensione), all'accesso di ogni utente (solo le categorie del suo profilo, anche su Remote Desktop), ogni N ore, sotto una soglia di spazio libero su `%SystemDrive%` (al massimo ogni 6 ore).
- **Dati**: `%ProgramData%\OnlyClean\` con permessi protetti (SYSTEM e Administrators scrittura, Users sola lettura): `config.toml`, `state.json`, `history.jsonl`, `logs\service.log`. Un `config.toml` il cui proprietario non è un amministratore viene ignorato.
- **Registro eventi**: avvio, arresto, riepilogo di ogni pulizia, avvisi ed errori nel registro Applicazione, origine `OnlyClean` (ID evento 1 informazione, 2 avviso, 3 errore). I testi stanno in `onlyclean-service.exe` stesso (tabella messaggi generata da `crates/service/build.rs`), senza dipendere da .NET.
- **Permessi sulla pipe**: chiunque abbia fatto l'accesso al PC può leggere stato, configurazione e storico e pulire il **proprio** profilo. Modificare le impostazioni, sospendere, pulire le categorie di sistema o tutti gli utenti richiede un **amministratore elevato** (con UAC, "Esegui come amministratore"). Il servizio riconosce il chiamante dalla pipe, mai dal contenuto del messaggio; le connessioni di rete sono rifiutate. Ogni utente può tenere aperte al massimo 8 connessioni, una richiesta deve arrivare entro 10 secondi e non può superare 1 MB: nessuno può occupare il servizio a danno degli altri.
- **Anti-impostore**: il servizio crea la pipe con proprietario SYSTEM e tray/CLI verificano il proprietario prima di inviare qualsiasi richiesta. Se il servizio è fermo e un altro utente crea `\\.\pipe\OnlyClean`, il client rifiuta la connessione. CLI e servizio vanno aggiornati insieme (l'MSI lo fa): un client nuovo non parla con un servizio 0.1.0/0.1.1.
- **Avanzamento e annullamento** (protocollo 2, dalla 0.2.0): durante analisi e pulizie CLI e tray mostrano la categoria in corso e i totali finora. Ctrl+C nella CLI (o Annulla nella tray) ferma l'esecuzione tra un file e l'altro e il report risulta "annullato"; un secondo Ctrl+C chiude subito la CLI. Ognuno può annullare ciò che ha avviato; una pulizia avviata da altri o automatica la annulla solo un amministratore. I client 0.1.x continuano a funzionare con il servizio nuovo, senza avanzamento.
- **Console di sviluppo**: `onlyclean-service console` non gira come SYSTEM, quindi la sua pipe ha un altro proprietario. Solo le build debug dei client la accettano, con `$env:ONLYCLEAN_DEV_PIPE = '1'`; le build release mai.
- **Accanto al servizio installato** (solo build debug): con `$env:ONLYCLEAN_PIPE_NAME = 'OnlyCleanDev'` servizio in console, CLI e tray usano `\\.\pipe\OnlyCleanDev` invece di `\\.\pipe\OnlyClean` (e accettano la pipe non di SYSTEM), quindi si provano senza fermare il servizio installato; la tray di prova è un'istanza a parte. Le build release ignorano la variabile.

```powershell
$env:ONLYCLEAN_PIPE_NAME = 'OnlyCleanDev'
cargo run -p onlyclean-service -- console --data-dir $env:TEMP\onlyclean-dev
cargo run -p onlyclean-cli -- service status       # in un altro terminale, con la stessa variabile
```

```powershell
onlyclean service status
onlyclean service history --limit 20
onlyclean service scan -v              # il tuo profilo + anteprima delle categorie di sistema
onlyclean service clean [--all-users]   # Ctrl+C annulla
onlyclean service apply config.toml    # amministratore
onlyclean service pause --hours 24     # amministratore
onlyclean service resume               # amministratore
```

## Tray e finestra

`onlyclean-tray` gira per ogni utente, senza privilegi, e passa sempre dal servizio per i file: non ne elimina mai da sola. L'unica eccezione è il registro dell'utente (HKCU), che la tray pulisce e ripristina da sé, con backup.

- **Icona**: clic per aprire la finestra; menu con Pulisci ora, Analizza, Annulla la pulizia in corso (quando ce n'è una), Pausa per 24 ore / Riprendi, Esci. Il tooltip mostra l'ultima pulizia.
- **Notifiche**: a fine pulizia (anche automatica) una notifica di Windows riporta lo spazio liberato.
- **Finestra**: Panoramica (stato del servizio, spazio libero, Analizza/Pulisci, pausa), Livelli e categorie, Pianificazione, Cartelle personalizzate (editor delle regole e "Prova regola", che elenca i file trovati con i permessi dell'utente senza eliminare nulla), Anteprima (per categoria e file più grandi), Storico, Registro, Informazioni. Durante un'analisi o una pulizia avviata dalla finestra, in basso compaiono barra di avanzamento e Annulla.
- **Amministratore**: salvare le impostazioni, mettere in pausa o riprendere, annullare pulizie altrui, pulire o ripristinare il registro di sistema (HKLM) richiede un amministratore elevato. Se la tray non lo è, rilancia sé stessa con UAC solo per quella richiesta; la richiesta viaggia sulla riga di comando (visibile nei dettagli di UAC), non in un file. Dopo una pulizia HKLM la tray riporta quante voci sono state rimosse e il nome del backup creato.
- **Un'istanza per sessione**: avviare di nuovo la tray (es. dal menu Start) apre la finestra di quella già attiva.
- Sviluppo: `cargo run -p onlyclean-tray -- --open`; con il servizio in console serve `$env:ONLYCLEAN_DEV_PIPE = '1'`, oppure `$env:ONLYCLEAN_PIPE_NAME` per provarla accanto alla tray e al servizio installati (solo build debug).

## Registro

Solo a richiesta, mai automatica. Categorie:

| Categoria | Dove | Proposta quando |
|---|---|---|
| Disinstallazioni orfane | `...\CurrentVersion\Uninstall` (HKLM, anche WOW6432Node, e HKCU) | il programma di disinstallazione non esiste e la cartella di installazione nemmeno. Mai pacchetti Windows Installer, componenti di sistema o aggiornamenti. |
| App Paths | `HKLM\...\App Paths` | l'eseguibile indicato non esiste |
| SharedDLLs | `HKLM\...\SharedDLLs` (anche WOW6432Node) | il file contato non esiste (si rimuove il singolo valore) |
| Associazioni di file | `HKCU\Software\Classes\<tipo>\shell\<verbo>` | il comando apre un programma che non esiste (mai CLSID, COM o comandi `DelegateExecute`) |
| Cronologia recenti (MRU) | Esplora file: Esegui, percorsi digitati, documenti recenti, finestre Apri/Salva | contiene voci: è privacy, non spazzatura |

Protezioni:
- un file è "mancante" solo se Windows risponde che non esiste (non per accesso negato), su un disco fisso locale, e fuori da `%windir%` e `WindowsApps`; dischi rimovibili o di rete non contano mai;
- si tocca solo una lista bianca di chiavi: mai `HKLM\SYSTEM`, servizi, driver o registrazioni COM;
- prima di rimuovere, una nuova analisi deve proporre ancora la stessa voce; poi si scrive il backup `.reg` e, se non riesce, non si modifica nulla;
- HKCU: lo fa il processo dell'utente, backup in `%LOCALAPPDATA%\OnlyClean\backups`. HKLM: solo un amministratore, tramite il servizio, backup in `%ProgramData%\OnlyClean\backups`.
- dalla tray, se di una categoria HKLM sono selezionate tutte le voci proposte, al servizio si manda la categoria invece dei singoli id (una sola conferma UAC anche con centinaia di SharedDLLs); il servizio la rianalizza e rimuove ciò che propone ancora.
- I backup sono normali file `.reg` (si aprono anche con regedit); il ripristino di OnlyClean riscrive chiavi e valori con tipo e byte identici e accetta solo chiavi delle categorie sopra.

```powershell
onlyclean registry scan                     # elenco numerato, niente modifiche
onlyclean registry clean --pick 1,3         # backup + rimozione delle voci 1 e 3 (chiede conferma)
onlyclean registry clean --category mru     # oppure --id <id>, --all; --yes per non chiedere
onlyclean registry backups
onlyclean registry restore registro-hkcu-20261212-101500.reg
```

## Livelli

| Livello | Cosa aggiunge |
|---|---|
| `light` | Temp utente, di Windows, di SYSTEM (`SystemTemp`) e dei servizi (> 24 h), miniature |
| `standard` (predefinito) | Cache Internet, browser (Edge, Chrome, Brave, Vivaldi, Opera, Firefox), shader DirectX e dei driver video, app di Microsoft Store (> 24 h), Desktop remoto, segnalazione errori, Ottimizzazione recapito, log di sistema > 30 giorni |
| `deep` | Download di Windows Update > 10 giorni (saltati se il servizio Windows Update è attivo), dump di arresti, cestino |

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

`recycle_bin` funziona solo quando la pulizia gira senza privilegi (CLI dell'utente): dal servizio o da un processo elevato la regola si limita a segnalare, perché lo spostamento nel cestino passa per percorso e un collegamento potrebbe dirottarlo.

Un percorso con `%USERPROFILE%`, `%LOCALAPPDATA%`, `%APPDATA%`, `%TEMP%` o `%USERSID%` viene applicato a ogni profilo utente, e ogni utente può pulirlo per sé tramite il servizio. Una regola con percorso fisso (es. `C:\AppLogs`) è di sistema: tramite il servizio la pulisce solo un amministratore elevato, a meno che la regola non abbia `allow_users = true` (predefinito `false`). In quel caso anche un utente standard può pulirla, ma non ne vede i nomi dei file.

## Sicurezza

Regole nel codice, non modificabili dalla configurazione:

- mai la radice di un disco, `C:\Windows`, `C:\Users`, `ProgramData`, un profilo utente, `AppData\Local|Roaming`, Documenti/Desktop/Immagini…, né una cartella che li contiene;
- mai dentro `System32`, `SysWOW64`, `WinSxS`, `Installer`, `servicing`, `Program Files`, OneDrive/Dropbox/Google Drive;
- le radici vengono canonicalizzate e nessun componente del loro percorso può essere un collegamento (salvo cartelle di sistema spostate, come `C:\Users` su un altro disco); una categoria per utente resta dentro il profilo di quell'utente e tutti i profili del PC sono protetti;
- ogni cartella viene aperta senza seguire collegamenti, il suo percorso reale viene riletto dall'handle e confrontato con quello atteso, e si elenca e si cancella solo tramite quell'handle: una cartella sostituita da una junction durante la pulizia viene rifiutata, mai seguita;
- il servizio pulisce le cartelle di un utente connesso con il token di quell'utente (seconda difesa);
- symlink, junction e segnaposto cloud non vengono mai seguiti né eliminati;
- file in uso saltati; con `schedule_locked_on_reboot` eliminati al riavvio solo se nessun utente non amministratore può modificare il loro percorso;
- l'età di un file è la più recente tra creazione e modifica.

## Sviluppo

Richiede Rust stabile (vedi `rust-toolchain.toml`) con toolchain MSVC.

```powershell
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p onlyclean-cli
```

## Licenza

MIT, vedi [LICENSE](LICENSE). Copyright (c) 2026 Danny Perondi. L'MSI mostra la licenza nella finestra di installazione e la copia in `C:\Program Files\OnlyClean\LICENSE.txt`.

