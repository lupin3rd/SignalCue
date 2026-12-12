# SignalCue

Hub di monitoraggio e instradamento per **OSC** (UDP) e **MIDI**, con interfaccia grafica in
tempo reale. Riceve messaggi, li mostra in un log filtrabile e li inoltra verso altri software —
in locale o in rete — secondo regole configurabili. Può anche **tradurre** fra i due protocolli.

A real-time monitor and router for **OSC** (UDP) and **MIDI**, with a GUI. It shows every message
it receives and forwards it to other software — locally or over the network — following rules you
write. It can also **translate** between the two protocols.

**Italiano** · [English](#english)

![Interfaccia di SignalCue](docs/screenshot.png)

## Italiano

```
   App A ──┐                                   ┌──> App C  (OSC 127.0.0.1:7000)
   Hardware├──> SignalCue ──> regole ──> sink ─┼──> Synth  (MIDI out)
   App B ──┘     (log + UI)                    └──> App D  (OSC 192.168.1.50:8000)
```

SignalCue è un **hub**, non uno sniffer: le applicazioni devono inviare a SignalCue, che si occupa
di smistare e duplicare. Non intercetta il traffico fra terzi.

### Cosa fa

- Ascolta OSC su UDP, su più porte, con avvio e arresto a caldo.
- Legge e scrive porte MIDI reali; crea porte MIDI **virtuali** (solo Linux).
- Log live con filtri, pausa e dettaglio; waterfall delle note MIDI.
- Regole di routing per indirizzo OSC, per canale e per CC MIDI.
- Bridge **MIDI → OSC** (valori normalizzati) e **OSC → MIDI** (note, CC, program change, pitch bend).
- Trasformazioni: riscrittura dell'indirizzo, scala dei valori, throttle, drop.
- Capture su file JSONL e replay della sessione come sorgente.
- Preset: quattro esempi inclusi e i tuoi, salvati come file TOML.
- Interfaccia in italiano e inglese, configurazione in TOML.
- Ingrandimento dell'interfaccia con `A-`/`A+` (o `Ctrl +/-`), e una finestra **Info** con
  versione, repository e link per offrirmi un caffè.

### Installazione

Non serve compilare nulla e non c'è nessun runtime da installare.

- **AppImage** (consigliata) — scarica `SignalCue-<versione>-x86_64.AppImage` dalle release, poi:

  ```bash
  chmod +x SignalCue-*.AppImage
  ./SignalCue-*.AppImage
  ```

- **tar.gz** — scompatta e lancia `./install.sh`: installa in `~/.local`, senza sudo
  (`./install.sh --system` per `/usr/local`, `--uninstall` per rimuovere).

- **Windows** — scompatta lo zip e doppio clic su `signalcue.exe`. Non c'è niente da installare:
  la configurazione nasce in `%APPDATA%\franceschini\signalcue\config\config.toml`.

**Requisiti** — Linux x86_64 con ALSA (per le porte MIDI). L'interfaccia usa OpenGL.

Se l'AppImage non parte perché manca `libfuse2` (Ubuntu 23.04 e successivi non la installano più),
ci sono due strade: `sudo apt install libfuse2t64`, oppure lanciarla con
`--appimage-extract-and-run`. In alternativa c'è il tar.gz, che non ha bisogno di FUSE.

**Windows** — c'è uno zip con **un solo `signalcue.exe`**: nessuna DLL, nessun installer, backend
WinMM. È sperimentale: compila e le porte MIDI reali dovrebbero funzionare, ma non è ancora stato
provato su hardware. Porte virtuali e controllo remoto non ci sono.

### Primi passi

1. Apri SignalCue: al primo avvio crea un listener OSC sulla porta `9000`.
2. Menu **Preset** per partire da un esempio: `OSC mixer`, `MIDI -> OSC`, `OSC -> MIDI`,
   `MIDI pass-through`.
3. Nella colonna **Sorgenti** aggiungi porte OSC e MIDI; in **Destinazioni** dove inoltrare.
4. In **Routing** crea le regole, con **Bridge** per cambiare protocollo e **Trasformazioni** per
   riscrivere indirizzi, scalare valori o limitare la frequenza.

Le porte MIDI virtuali (`SignalCue A`, `SignalCue Out`) esistono **solo mentre SignalCue è
aperto**: le altre applicazioni le trovano fra le loro uscite e i loro ingressi MIDI.

### Configurazione

Tutto sta in un file solo, creato al primo avvio:

```
~/.config/signalcue/config.toml
```

Il file si può modificare a mano: SignalCue lo rilegge all'avvio. I preset che salvi tu sono in
`~/.config/signalcue/presets/*.toml`, accanto alla configurazione.

### Compilare dai sorgenti

Serve Rust 1.88 o successivo ([rustup](https://rustup.rs)).

```bash
git clone https://github.com/lupin3rd/SignalCue.git
cd SignalCue
cargo run --release
```

Sono necessari `pkg-config`, `libasound2-dev` e le librerie di sviluppo per X11/Wayland.

### Licenza

GPL-3.0-or-later — vedi [LICENSE](LICENSE).

## English

```
   App A ──┐                                   ┌──> App C  (OSC 127.0.0.1:7000)
   Hardware├──> SignalCue ──> rules ───> sink ─┼──> Synth  (MIDI out)
   App B ──┘     (log + UI)                    └──> App D  (OSC 192.168.1.50:8000)
```

SignalCue is a **hub**, not a sniffer: applications must send to SignalCue, which fans the messages
out. It does not intercept traffic between third parties.

### What it does

- Listens to OSC over UDP on several ports, started and stopped at runtime.
- Reads and writes real MIDI ports; creates **virtual** MIDI ports (Linux only).
- Live log with filters, pause and message detail; a note waterfall for MIDI.
- Routing rules by OSC address, MIDI channel and CC.
- **MIDI → OSC** bridge (values normalised) and **OSC → MIDI** (notes, CC, program change, pitch bend).
- Transformations: address rewrite, value scaling, throttle, drop.
- Capture to JSONL and replay of a session as a source.
- Presets: four built-in examples plus your own, stored as TOML files.
- Interface in Italian and English, configuration in TOML.
- Interface zoom with `A-`/`A+` (or `Ctrl +/-`), and an **Info** window with the version, the
  repository and a link to buy me a coffee.

### Installation

Nothing to compile, no runtime to install.

- **AppImage** (recommended) — download `SignalCue-<version>-x86_64.AppImage` from the releases,
  then:

  ```bash
  chmod +x SignalCue-*.AppImage
  ./SignalCue-*.AppImage
  ```

- **tar.gz** — unpack and run `./install.sh`: it installs into `~/.local` without sudo
  (`--system` for `/usr/local`, `--uninstall` to remove).

- **Windows** — unzip and double-click `signalcue.exe`. Nothing to install: the configuration is
  created in `%APPDATA%\franceschini\signalcue\config\config.toml`.

**Requirements** — Linux x86_64 with ALSA (for MIDI ports). The GUI needs OpenGL.

If the AppImage does not start because `libfuse2` is missing (Ubuntu 23.04 and later no longer
install it), either `sudo apt install libfuse2t64`, or run it with `--appimage-extract-and-run`.
The tar.gz needs no FUSE and works the same.

**Windows** — there is a zip with a single `signalcue.exe`: no DLL, no installer, WinMM backend.
It is experimental: it builds and real MIDI ports should work, but it has not been run on hardware
yet. Virtual ports and remote control are missing.

### Getting started

1. Open SignalCue: on first start it creates an OSC listener on port `9000`.
2. Use the **Preset** menu for a starting point: `OSC mixer`, `MIDI -> OSC`, `OSC -> MIDI`,
   `MIDI pass-through`.
3. In **Sources** add OSC and MIDI ports; in **Destinations** choose where to forward.
4. In **Routing** write the rules, using **Bridge** to change protocol and **Transformations** to
   rewrite addresses, scale values or limit the rate.

The virtual MIDI ports (`SignalCue A`, `SignalCue Out`) exist **only while SignalCue is running**:
other applications see them among their own outputs and inputs.

### Configuration

Everything is in one file, created on first start:

```
~/.config/signalcue/config.toml
```

You can edit it by hand: SignalCue reads it at startup. Presets you save live in
`~/.config/signalcue/presets/*.toml`, next to the configuration.

### Building from source

Rust 1.88 or later ([rustup](https://rustup.rs)) is required.

```bash
git clone https://github.com/lupin3rd/SignalCue.git
cd SignalCue
cargo run --release
```

You need `pkg-config`, `libasound2-dev` and the X11/Wayland development libraries.

### License

GPL-3.0-or-later — see [LICENSE](LICENSE).
