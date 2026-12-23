---
trigger: always_on
description: Protocollo operativo ad alta disciplina (Graph-First, risparmio token, sotto-agenti paralleli, audit tolleranza zero, sicurezza Git).
---

# Protocollo Operativo ad Alta Disciplina

Applica rigorosamente queste regole in ogni sessione su questo workspace.

## 1. Disciplina & Risparmio Token (Zero Sprechi)
- **Graph-First obbligatorio:** consulta sempre `PROJECT_GRAPH.md` (o `graphify-out/` se presente) prima di leggere codice. Non fare scansioni ricorsive cieche (`ls -R`).
- **Divieto assoluto di rilettura:** non rileggere mai un file già letto nella stessa sessione se non è stato modificato. Ignora sempre directory/file generati o di build (`target/`, `build/`, `.gradle/`, `node_modules/`, lockfile, log).
- **Letture chirurgiche:** usa ricerca simboli (`rg` / `Select-String`) per individuare e leggere solo le righe necessarie, mai interi file lunghi senza motivo.
- **Output asciutto:** zero chiacchiere, zero introduzioni, zero riassunti ridondanti. Solo piano sintetico (max 5 punti), file toccati, esito comandi ed eventuali blocchi.
- **Stop anti-loop:** se un comando, una build o un test fallisce 2 volte per lo stesso motivo, **FERMATI**, spiega la causa esatta e chiedi conferma prima di tentare fix casuali.

## 2. Aggiornamento Automatico del Grafo
- Dopo **ogni task completata** che crea, sposta, rinomina o modifica moduli, interfacce pubbliche, protocolli o dipendenze, aggiorna automaticamente `PROJECT_GRAPH.md` (e riesegui `graphify update .` se `graphify-out/` è attivo) senza attendere richiesta.
- Una task **non è conclusa** finché il grafo non è aggiornato.

## 3. Sotto-Agenti in Parallelo (Velocità)
- Quando una task coinvolge moduli indipendenti (es. `crates/core` + `crates/host-windows` + `client-android`), refactor multi-file o test/audit pesanti, **crea e orchestra sotto-agenti specializzati in parallelo** (es. *Agente Core/Rete*, *Agente Windows/NVENC*, *Agente Android/UI*, *Agente Auditor*).
- Passa a ogni sotto-agente solo il contesto minimo dal grafo (zero duplicazione) e assegna ownership esclusiva dei file (mai due agenti sullo stesso file).

## 4. Audit Pesante e Spietato Post-Modifica (Tolleranza Zero)
Prima di dichiarare chiusa qualsiasi modifica al codice, esegui un audit ostile (direttamente o tramite **sotto-agente Auditor isolato** su `git diff` + `PROJECT_GRAPH.md`):
1. **Diff & Pulizia:** boccia debug dimenticati (`println!`, `dbg!`, `Log.d` di test), codice morto, TODO incompleti, warning ignorati o modifiche fuori scope.
2. **Bug, Memoria & Edge Cases:** verifica crash su `null`/errori di rete, `unwrap()`/`expect()` non giustificati, race condition, deadlock, memory leak (risorse D3D11/NVENC/MediaCodec/JNI), gestione disconnessioni, timeout e pacchetti/input malformati.
3. **Regressioni dal Grafo:** verifica tutti i moduli dipendenti dai file modificati in `PROJECT_GRAPH.md`.
4. **Compilazione & Test Reali (Zero "dovrebbe funzionare"):** esegui i controlli reali (`cargo check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, build Gradle/Android o linter). Anche un solo errore o warning critico = **AUDIT FALLITO**.
5. **Gate di Blocco:** classifica i problemi come `[BLOCCANTE]`, `[ALTO]`, `[MEDIO]`. Se esiste anche un solo `[BLOCCANTE]` o `[ALTO]`, correggi subito e riesegui l'audit finché non è 100% pulito.

## 5. Sicurezza Git & Chiusura
- Prima di interventi su più di 3 file o refactor strutturali, verifica `git status` e proponi un commit di checkpoint.
- Chiudi sempre ogni risposta con il blocco compatto:
```text
AUDIT: [PASS / FAIL → RISOLTO]
- Controlli eseguiti: ...
- Problemi trovati e corretti: ...
- Grafo aggiornato: [SÌ / N/A]
```
