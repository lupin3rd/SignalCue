# SignalCue — pacchetto portabile (Linux x86_64)

Contiene i binari già compilati: sulla macchina di destinazione **non serve Rust,
né cargo, né compilare nulla**.

```
bin/signalcue                     interfaccia grafica
bin/signalcued                    daemon headless
install.sh                        installazione / disinstallazione
presets/*.toml                    configurazioni di esempio
config/config.toml                configurazione della macchina di origine
share/applications/…              voce di menu
share/icons/…                     icona
share/doc/signalcue/              README, LICENSE
SHA256SUMS                        checksum dei binari
```

## Requisiti della macchina di destinazione

| Requisito | Note |
|---|---|
| Linux **x86_64** | altri architetture: ricompilare dai sorgenti |
| **glibc ≥ 2.35** | Ubuntu 22.04+, Debian 12+, Devuan 5+, Mint 21+, Fedora 36+, Arch |
| **ALSA** (`libasound.so.2`) | obbligatorio: gestisce le porte MIDI |
| OpenGL + X11 o Wayland | serve solo alla GUI, non al daemon |

Installazione delle dipendenze:

```bash
sudo apt install libasound2        # Debian / Ubuntu / Devuan / Mint
sudo dnf install alsa-lib          # Fedora
sudo pacman -S alsa-lib            # Arch
```

Verifica esplicita della versione glibc:

```bash
ldd --version | head -1            # deve essere 2.35 o superiore
```

## Installazione (consigliata)

```bash
tar -xzf signalcue-*-linux-x86_64.tar.gz
cd signalcue-*-linux-x86_64
sha256sum -c SHA256SUMS            # i binari sono integri

./install.sh --with-config         # in ~/.local, senza sudo
# oppure
./install.sh --system --with-config # in /usr/local, serve sudo
```

`--with-config` copia `config/config.toml` in `~/.config/signalcue/` **solo se
non esiste già**: durante una migrazione la configurazione in arrivo non
sovrascrive quella di un'installazione esistente.

Per disinstallare: `./install.sh --uninstall` (aggiungi `--system` se hai
installato in `/usr/local`). Configurazione e capture dell'utente restano.

## Uso senza installare

I binari sono autonomi, si possono lanciare dal pacchetto scompattato:

```bash
./bin/signalcue                     # GUI con motore locale
./bin/signalcued --check            # valida la configurazione (0 = ok)
./bin/signalcued --config presets/osc-mixer.toml
./bin/signalcue --connect           # GUI collegata a un daemon locale
```

Utile per un primo giro di prova prima di toccare il sistema.

## Cosa migrare dalla vecchia macchina

Solo due percorsi, entrambi dell'utente:

```bash
# configurazione
~/.config/signalcue/config.toml

# registrazioni (se hai usato il pulsante Registra)
~/.local/share/signalcue/captures/*.jsonl
```

Copia la configurazione nella stessa posizione sulla macchina nuova (o usa
`install.sh --with-config`). Le captures sono file `.jsonl` e si riproducono
aggiungendoli come sorgente **Replay** dall'interfaccia; servono solo se ti
interessa riavere le sessioni registrate.

Se usavi il daemon su un'altra macchina, `signalcued` e la GUI devono essere
della **stessa versione**: il protocollo di controllo è interno.

## Dove scrive i dati

| Cosa | Percorso |
|---|---|
| Configurazione | `$XDG_CONFIG_HOME/signalcue/config.toml` (`~/.config/…`) |
| Capture | `$XDG_DATA_HOME/signalcue/captures/` (`~/.local/share/…`) |
| Socket del daemon | `$XDG_RUNTIME_DIR/signalcue/signalcue.sock`, permessi `0600` |

Nessuna porta di rete viene aperta dal canale GUI↔daemon: è un socket locale.

## Alternativa: AppImage

Se preferisci un solo file senza installare nulla:

```bash
chmod +x SignalCue-0.3.0-x86_64.AppImage
./SignalCue-0.3.0-x86_64.AppImage
```

L'AppImage contiene gli stessi due binari (`signalcue`, `signalcued`) ma avvia
da sola la GUI. Serve `libfuse2`; senza FUSE si può estrarre ed eseguire:

```bash
./SignalCue-0.3.0-x86_64.AppImage --appimage-extract-and-run
```

Sul server conviene comunque il tarball: il daemon headless non ha bisogno di
FUSE né di un display.

## Se qualcosa non parte

**`error while loading shared libraries: libasound.so.2`** — manca ALSA:
installa `libasound2` (Debian/Ubuntu) o `alsa-lib` (Fedora/Arch).

**`version 'GLIBC_2.35' not found`** — sistema troppo vecchio (es. Ubuntu 20.04,
Debian 11). Due strade: aggiornare la distro, oppure ricompilare dai sorgenti
sulla macchina (`./signalcue.sh`, serve Rust ≥ 1.88).

**La finestra non si apre / errore OpenGL** — manca lo stack grafico. Su
server senza display la GUI non parte per definizione: usa `signalcued`.

**Nessuna porta MIDI nell'elenco** — controlla che l'utente sia nel gruppo
`audio` e che ALSA veda l'hardware (`aconnect -l`).

**Le porte virtuali non si vedono** — `SignalCue` e `SignalCue Out` esistono
solo mentre l'applicativo è aperto.
