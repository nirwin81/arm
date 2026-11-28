# arm

A command line tool for inspecting the ratings stored in audio files. It runs on Linux, Windows and macOS.

## Installation

Download the installer for your system from the GitHub Releases page:

- **Windows:** `arm-<version>-x86_64.msi`. It installs `arm` and adds it to your `PATH`, so open a new terminal afterwards.
- **macOS:** `arm-<version>-macos-universal.pkg` (Intel and Apple Silicon). It installs `/usr/local/bin/arm`.
- **Debian / Ubuntu:** `sudo apt install ./arm_<version>-1_amd64.deb`
- **Fedora / RHEL:** `sudo dnf install ./arm-<version>-1.x86_64.rpm`
- **Other Linux:** unpack `arm-<version>-x86_64-linux.tar.gz` and put `arm` on your `PATH`.

The installers are not code-signed yet. Windows and macOS show a warning the first time; see [packaging/README.md](packaging/README.md). To build from source, run `cargo install --path .`.

## Usage

```
arm (-sf <FILE> | -sd <DIR>) (-c | -cd | -w <N>)... [-sr <N>] [-dd <DIR> [-dr]] [-t] [-l]
arm -l

  -sf <FILE>   Source file to process
  -sd <DIR>    Source directory to process (searched recursively)
  -c           Check the rating stored in each file and report which
               audio player(s) most likely set it
  -cd          List only files with several ratings that differ,
               showing each rating and the application that
               likely set it (not with -c)
  -w <N>       Write each file's rating to location number N, converted
               to that location's scale, then verify the file
  -l           List every known rating location with its number
               (printed first when combined with -c or -w)
  -sr <N>      Only use the rating from location number N (see -l)
  -dd <DIR>    With -w, save modified files under DIR and leave the
               originals unchanged (keeps the -sd folder structure)
  -dr          With -dd, replace files that already exist in DIR
  -t           With -w, test run: simulate everything, change nothing
```

`-sf` and `-sd` are mutually exclusive, and you must give one of them unless `-l` is the only option. `-sr` requires `-c`, `-cd` or `-w`, `-c` and `-cd` can't be combined, `-dd` requires `-w`, `-dr` requires `-dd`, and `-t` requires `-w`.

Example:

```
$ arm -sf song.mp3 -c
song.mp3
  ID3v2 POPM (identifier "no@email")
    Rating : ****- (4/5)  [raw value: 196]
    Likely set by: MediaMonkey
```

To read only one location, for example Clementine's `FMPS_RATING` in FLAC/Ogg files:

```
$ arm -l              # find the number: 6 = Vorbis comment FMPS_RATING
$ arm -sd ~/Music -c -sr 6
```

## Finding files whose ratings differ (`-cd`)

`-cd` lists only files with two or more ratings that aren't effectively the same, and shows all of their ratings in the same format as `-c`. Ratings are compared as 0–5 stars, so POPM 196, `RATING=80` and `FMPS_RATING=0.8` all count as 4 stars and don't differ. As with `-w`, 0 (unrated) values are ignored, and so are values that can't be interpreted. They still appear in a listed file's ratings but are never compared. With `-sr`, only ratings in that location are compared, for example to find files with several POPM frames that disagree. The summary counts files with differing ratings, files with consistent ratings, and files without a rating.

`-cd` is a report only and never changes what `-w` does. It runs as a separate pass at the start of the command, before any file is changed, so it shows the ratings as they were. When it's combined with `-w` (or `-t`), its listing is printed first, followed by a divider line and then the normal output.

```
$ arm -sd ~/Music -cd
Files whose ratings differ:

/home/me/Music/A/song.flac
  Vorbis comment RATING
    Rating : ****- (4/5)  [raw value: 80]
    Likely set by: MusicBee, MediaMonkey
  Vorbis comment RATING:x@y
    Rating : *---- (1/5)  [raw value: 0.2]
    Likely set by: Quod Libet / Ex Falso
```

## Writing ratings (`-w`)

`-w <N>` converts each file's rating into location N's rating system and writes it **to the original file**, unless `-dd` is given (see below). Run `arm -l` to see the numbers.

- **Which rating is converted:** with `-sr`, the rating in that location. Without it, ratings from every other location are used. If they disagree, the first non-zero rating found is used (read order: ID3v2, Vorbis, APE, MP4), and a `Note` line lists the ratings that were ignored.
- **Scales:** POPM 0–255 (whole stars only), FMPS and Quod Libet 0.0–1.0, MP4 `rate` 0–100. A plain `RATING` field keeps an existing 1–5 scale, otherwise it uses 0–100.
- **Existing entries** in the target location are all updated, keeping their names, for example another player's POPM identifier. If there are none, a standard entry is created: POPM `Windows Media Player 9 Series`, `FMPS_RATING`, `RATING:quodlibet@lists.sacredchao.net`, `RATING`, or MP4 `----:com.apple.iTunes:<name>`.
- **Skipped files:** files whose format can't hold the target tag type, files with no rating, files rated 0, and files whose target already holds the correct value are all skipped.
- **ID3v2.3 tags stay v2.3.** FLAC cover art is kept.

Before writing, the original is copied to the temp directory. After writing, an **integrity check** runs. If any part fails, the original is restored. The check confirms that:

1. the file still parses (strictly, if the original did);
2. the audio properties are unchanged (duration, sample rate, channels, bit depth);
3. the audio data is byte-for-byte unchanged (FLAC frames, MPEG/AAC/APE/WavPack/Musepack audio between tags, WAV/AIFF sound chunk, MP4 `mdat`, Ogg audio packets);
4. all non-rating metadata, including pictures, is unchanged;
5. the new rating reads back with the expected value.

### Saving to a destination directory (`-dd`)

With `-dd <DIR>`, the originals are never modified. Each modified file is saved under `DIR` instead:

- With `-sd`, at the same relative path, so `src/Artist/Album/01.flac` becomes `DIR/Artist/Album/01.flac`. Missing folders are created.
- With `-sf`, as `DIR/<file name>`.

Only files that receive a new rating are saved. Skipped and already-correct files are not copied. Each copy is built under a temporary name next to its destination and is renamed into place only after it passes the integrity check. A failure therefore never leaves a damaged file in `DIR` or overwrites an earlier good one. If a file already exists at the destination path, it is left alone and that source file is skipped. Add `-dr` to replace it. `DIR` must not be the source directory.

### Test run (`-t`)

`-t` rehearses a `-w` run without changing anything: no source files, no files in `-dd`, and no new folders. Every decision is made exactly as in a real run (which rating to use, skips, already-correct files). For each file that would be written, the rating is written to a throwaway copy in the temp directory and the full integrity check runs on that copy, so write errors and integrity failures appear in the test output too. Problems a copy can't reveal are checked directly: a read-only original (in-place mode), or a destination that is the source file. The summary is labelled `TEST RUN` and shows what a real run would most likely do:

```
Summary (TEST RUN: no files were changed; this is what a real run would do)
  Would be written           2  (integrity check passed on test copies; would be saved under out)
  ...
```

Some things can still differ in a real run, for example running out of disk space, or files changing between the test and the real run.

## Summary

Every `-c`, `-cd` or `-w` run ends with a summary. It shows:

- files processed, and files that could not be read;
- with `-c`, how many files have a rating and how many don't;
- with `-w`, how many ratings were written, how many files were already up to date, and how many were skipped or failed, each broken down by reason;
- how many files had disagreeing ratings (the first one found was used);
- how many files had audio that the integrity check could not compare;
- the paths of any originals that could not be restored automatically;
- the exit code.

```
Summary
  Files processed            7
  Could not be read          1
  Ratings written            2  (integrity check passed; saved under out, originals unchanged)
  Already up to date         1
  Skipped                    3
      destination file already exists (use -dr)        1
      Mpeg files can't store Vorbis comment tags       1
      no rating to convert                             1
  Failed                     0
  First rating used          1  (ratings disagreed; see Note lines)
  Exit code                  1  (finished with errors)
```

Exit codes: `0` success, `1` a file could not be read or a write failed, `2` usage error.

## How players are identified

No single standard defines how a rating is stored. The tool reads every rating-like field and guesses the player from:

| Where | Clue | Example |
|---|---|---|
| ID3v2 `POPM` frame | the stored email or identifier | `no@email` → MediaMonkey, `rating@winamp.com` → Winamp |
| ID3v2 `TXXX` / Vorbis / APE / MP4 freeform `FMPS_RATING` | field name (0.0–1.0 scale) | Clementine, Strawberry, Amarok |
| Vorbis `RATING:<email>` | field name (0.0–1.0 scale) | Quod Libet / Ex Falso |
| `RATING` field | value range | 1–5 → foobar2000 / Mp3tag; 0–100 → MusicBee / MediaMonkey |
| MP4 `rate` atom | field name (0–100 scale) | MediaMonkey, MusicBee, Mp3tag |

Every rating found is listed, not just the first. That includes repeated fields and fields holding several values (such as null-separated ID3v2.4/APE values or duplicate MP4 atoms), which are labelled `[value n/N]`.

These are heuristics. Many players copy the Windows Media Player `POPM` identifier for compatibility, so that one maps to several players. Players such as iTunes/Music and Rhythmbox keep ratings in their library database instead of the file, so this tool cannot see those ratings.

Supported formats: MP3, FLAC, Ogg Vorbis/Opus/Speex, MP4/M4A, AAC, APE, WavPack, Musepack, WAV and AIFF.

## Building

Release installers are built by GitHub Actions; see [packaging/README.md](packaging/README.md).

```
cargo build --release
cargo test
```

CI (`.github/workflows/ci.yml`) builds and tests on Linux, Windows and macOS.

## License

GPL-3.0-or-later. See [LICENSE](LICENSE).
