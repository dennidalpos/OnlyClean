# Roadmap

1. **Fondamenta** — workspace Cargo, CI, `onlyclean-core` (config, livelli, regole). ✅
2. **Motore + CLI** — categorie integrate, protezione percorsi, anteprima/pulizia, `onlyclean`. ✅
3. **Servizio Windows** (`onlyclean-service`, LocalSystem, avvio automatico) — trigger all'avvio, al logon (`SERVICE_CONTROL_SESSIONCHANGE`), a intervalli e con poco spazio libero; Event Log; IPC su named pipe con ACL (impostazioni di macchina solo per gli amministratori). ✅
   - Da verificare su macchina reale da amministratore: `install`, trigger all'avvio e al logon come LocalSystem, Registro eventi.
4. **Tray + interfaccia Slint** (`onlyclean-tray`, senza privilegi) — Panoramica, Livelli e categorie, Pianificazione, Cartelle personalizzate, Anteprima, Registro, Storico. Salvare le impostazioni richiede un amministratore elevato: la tray rilancia sé stessa con UAC solo per quell'azione. ✅ (tray con l'elemento SystemTrayIcon di Slint; la scheda Registro arriva con la fase 5)
   - Da verificare su macchina reale con l'MSI: avvio all'accesso, notifiche, UAC.
5. **Registro (solo a richiesta)** — categorie conservative (disinstallazioni orfane, App Paths inesistenti, MRU, SharedDLLs mancanti, associazioni a eseguibili mancanti), anteprima obbligatoria, backup `.reg`, ripristino. Mai `HKLM\SYSTEM`, driver, servizi, COM. ✅ (0.2.0: crate `onlyclean-registry`, scheda Registro nella tray, `onlyclean registry`, richieste HKLM al servizio solo da amministratore)
   - Da verificare su macchina reale con l'MSI: pulizia e ripristino di voci HKLM tramite UAC.
   - Esito delle operazioni HKLM via UAC nella tray e categorie intere per nome (niente limite della riga di comando). ✅ (0.2.1)
6. **Installer MSI (WiX)** — servizio, tray all'avvio, ACL su `%ProgramData%\OnlyClean`, installazione silenziosa con proprietà per il livello, disinstallazione pulita. ✅ (anticipata prima della fase 4)
   - Da verificare su macchina reale: installazione, aggiornamento, disinstallazione, `/qn LEVEL=...`.
   - Tray nell'MSI con avvio all'accesso e collegamento nel menu Start. ✅
   - Tray avviata subito a fine installazione (`LAUNCHTRAY`). ✅ (0.1.4)
   - Avanzamento in streaming e Annulla per analisi e pulizie (protocollo 2). ✅ (0.2.0)
7. Pubblicazione e firma del codice.
   - Release GitHub dal tag `vX.Y.Z` con MSI, SHA-256 e note da `CHANGELOG.md`. ✅ (0.2.1)
   - Aggiornamenti silenziosi come SYSTEM: chiusura di tray e CLI in tutte le sessioni, tray riavviata dal servizio. ✅ (0.2.5)
   - Firma Authenticode di exe e MSI: da scegliere il certificato.
8. **Sicurezza della pulizia come SYSTEM** — cancellazione per handle verificato, niente collegamenti nei percorsi delle radici, impersonazione dell'utente connesso, cestino e riavvio limitati con privilegi. ✅ (0.2.2)
   - Pipe del servizio: tempo limite sulla richiesta, al massimo 8 connessioni per utente, richieste fino a 1 MB lette a blocchi. ✅ (0.2.3)
   - Tempo limite anche sulla risposta, log dei client senza SID leggibile, ripiego della pipe solo su istanze proprie. ✅ (0.2.4)
