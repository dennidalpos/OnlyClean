# Novità

Le note di ogni release GitHub sono la sezione della sua versione. Gli MSI non sono ancora firmati: Windows SmartScreen può chiedere conferma all'apertura. Il file `.sha256` allegato serve a controllare il download:

```powershell
(Get-FileHash .\OnlyClean-<versione>-x64.msi -Algorithm SHA256).Hash
```

## Non ancora rilasciato

- Categorie: nuovi percorsi standard di Windows 10/11. Temp di Windows comprende ora `%WINDIR%\SystemTemp` (la cartella temporanea di SYSTEM introdotta dagli aggiornamenti del 2024) e le Temp dei servizi LocalService e NetworkService. Log di sistema vecchi comprende anche WindowsUpdate, waasmedic, SIH, NetSetup e DPX.
- Categorie: la cache dei browser Chromium copre anche i canali Beta, Dev e Canary di Edge e Chrome, Brave, Vivaldi e Opera, più le cache degli shader GPU (GrShaderCache, ShaderCache, Dawn). Firefox comprende anche la cache di avvio. Cache shader comprende le cache dei driver NVIDIA, AMD e Intel.
- Categorie nuove (livello Standard): "Cache app di Microsoft Store" (cache e temp delle app Store più vecchi di 24 ore) e "Cache Desktop remoto".
- Configurazione: una categoria sconosciuta in `[providers]` (per esempio da un'altra versione) viene ignorata con un avviso nel log del servizio e in `onlyclean config check`. Prima invalidava tutto il file e il servizio tornava alle impostazioni predefinite.
- Tray: mentre gira un'analisi o una pulizia avviata dalla finestra, "Analizza" e "Pulisci ora" nel menu dell'icona sono disattivati. Prima una seconda richiesta riceveva "il servizio sta già pulendo" e nascondeva l'avanzamento della prima.
- Tray: finestra più bassa (altezza minima 520 px, la Panoramica scorre), messaggi di errore leggibili anche col tema scuro, etichette accessibili per lettori di schermo su campi e selettori, "Deseleziona tutto" nel Registro, avviso UAC solo per chi non è amministratore.

## 0.2.5 (2026-12-13)

- Installer: gli aggiornamenti silenziosi (GPO, Intune, SCCM con `msiexec /qn` come SYSTEM) chiudono da sé tray e riga di comando in tutte le sessioni degli utenti collegati, oltre al servizio, così nessun file resta bloccato.
- Servizio: alla prima partenza dopo un'installazione o un aggiornamento aspetta che Windows Installer abbia finito e riavvia la tray, senza privilegi, in ogni sessione utente aperta dove non è attiva. Una tray della versione precedente rimasta aperta viene sostituita. Succede una volta per pacchetto installato: un riavvio del PC o del servizio non la riapre. Il log del servizio riporta sessioni trovate e tray avviate.
- Installer: una reinstallazione dello stesso pacchetto non chiude più tray e riga di comando; una nuova build della stessa versione aggiorna quella installata invece di affiancarla.

## 0.2.4 (2026-12-13)

- Servizio: anche la risposta finale ha un tempo limite (30 secondi). Un client che non la legge non tiene più occupati un thread e uno dei suoi 8 posti.
- Servizio: viene registrato nel log quando non si riesce a leggere l'utente del processo client, che allora finisce nel gruppo condiviso di connessioni "?".
- Servizio: se non riesce a creare una nuova istanza della pipe, si aggancia a una istanza successiva solo mentre una delle sue è ancora aperta. Non può più finire su una pipe creata da altri e resta raggiungibile durante una pulizia lunga.
- Tray, cartelle personalizzate: con l'azione "Sposta nel cestino" la finestra spiega che le pulizie del servizio (automatiche e "Pulisci ora") elencano soltanto i file, senza spostarli. Il cestino funziona solo con `onlyclean clean` da un prompt senza privilegi. Anche la nota nel report è più chiara.

## 0.2.3 (2026-12-12)

- Servizio: un client ha 10 secondi per inviare la richiesta, poi la connessione viene chiusa; al massimo 8 connessioni aperte per utente; le richieste sono limitate a 1 MB e la memoria cresce solo con i dati ricevuti. Un utente non può più rendere il servizio irraggiungibile per gli altri.
- Servizio: un client lento a scrivere la richiesta non viene più scartato come "non identificabile".

## 0.2.2 (2026-12-12)

Correzioni di sicurezza: aggiornare. Nella 0.2.1 e precedenti un utente standard poteva far cancellare al servizio file fuori dalle cartelle previste.

- Pulizia per handle: ogni cartella e ogni file vengono aperti senza seguire collegamenti, il percorso reale viene verificato e la cancellazione passa per quell'handle. Una cartella sostituita da una junction durante la pulizia viene rifiutata.
- Nessun collegamento nel percorso di una radice (salvo cartelle di sistema spostate); le categorie per utente restano nel profilo dell'utente e tutti i profili del PC sono protetti.
- Il servizio pulisce le cartelle di un utente connesso con il token di quell'utente.
- Con privilegi (servizio o riga di comando elevata) l'azione "cestino" si limita a segnalare e l'eliminazione al riavvio si pianifica solo su percorsi che nessun utente non amministratore può modificare.

## 0.2.1 (2026-12-12)

- Tray, registro di sistema (HKLM): dopo la conferma UAC riporta quante voci sono state rimosse e il nome del backup creato; dopo un ripristino nomina il backup usato.
- Tray, registro di sistema: se di una categoria sono selezionate tutte le voci proposte, la richiesta la indica per nome, così basta una sola conferma UAC anche con centinaia di voci SharedDLLs. Con troppe voci singole un messaggio spiega come procedere.
- Protocollo: `RegistryClean` accetta un elenco facoltativo di categorie. Servizio, CLI e tray vanno aggiornati insieme (l'MSI lo fa).
- Motore: una regola personalizzata con uno schema non valido segue lo stesso percorso delle altre categorie nei totali di avanzamento.
- Sviluppo: nelle build debug `ONLYCLEAN_PIPE_NAME` fa girare servizio in console, CLI e tray su una pipe separata, accanto al servizio installato.
- CI più veloce quando cambiano solo le versioni dei crate interni.

## 0.2.0 (2026-12-12)

- Avanzamento in tempo reale e annullamento di analisi e pulizie (protocollo 2): Ctrl+C nella CLI, barra e Annulla nella tray, "Annulla la pulizia in corso" nel menu.
- Pulizia del registro conservativa e solo a richiesta (fase 5): cinque categorie, anteprima, backup `.reg` e ripristino; HKCU dal processo dell'utente, HKLM tramite il servizio solo per gli amministratori. Comandi `onlyclean registry` e scheda Registro nella tray.
- Eseguibili più piccoli (profilo release ottimizzato per dimensione).

## 0.1.4 (2026-12-12)

- L'MSI avvia la tray a fine installazione (`LAUNCHTRAY`; con `/qn` solo se `LAUNCHTRAY=1`).

## 0.1.3 (2026-12-12)

- Tray per utente con finestra delle impostazioni (Slint), notifiche e richieste da amministratore tramite UAC (fase 4).

## 0.1.2 (2026-12-11)

- Correzioni del servizio e dell'MSI dalle prove reali; i client rifiutano una pipe che non appartiene a LocalSystem.

## 0.1.1 (2026-12-11)

- Il livello scelto all'installazione resta valido se `config.toml` non indica `level`.

## 0.1.0 (2026-12-11)

- Modello, motore di pulizia e CLI (fasi 1–2), servizio Windows con pipe (fase 3), installer MSI con WiX 5.
