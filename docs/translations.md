# Translations

Horizon's own text (its menus, settings and the launcher) is translated into about 85 languages. Vanilla's text
comes from the player's own Minecraft install and is not translated here. Most of Horizon's translations were
written by machine, and players reported some of them as wrong, so the project decided on 2026-11-09 that every
machine-written string carries an **unreviewed** mark until a person who speaks the language has read it. Players see
no difference: the mark lives in a file the game and the launcher never read.

This page says where the text lives, what a mark is worth and how to review a language.

## Where the text lives

| | Files | Keys | Read by |
|---|---|---|---|
| Game | `crates/horizon-client/assets/horizon/lang/<code>.json` (`fr_fr`, `de_de`...) | `horizon.options.foo` style; `en_us.json` is the reference | `crates/horizon-client-core/src/lang.rs` (`Text::tr`, `lang::get`); a missing key falls back to English |
| A crate's own text | `crates/<name>/assets/lang/<code>.json`, the same shape | the crate's own keys, never one of the engine's | the same, once the crate registers them ([layers.md](layers.md#lang-files-horizon_platformlang)) |
| Launcher | `launcher/lang/<code>.json` (`fr`, `de`, `pt-br`...); `en.json` is the identity source catalog | the English sentence itself | `launcher/src/i18n.rs` (`tr("…")`, `trf("… {arg} …")`) |
| Review record | `tools/lang_review/game/<code>.json`, `tools/lang_review/<crate name>/<code>.json`, `tools/lang_review/launcher/<code>.json` | the same keys, with the text a person checked | `tools/lang_coverage.py` only |

An entry is **reviewed** when the review record holds its key with exactly its present text. Anything else is
unreviewed: an entry the record does not hold, and one whose text changed since a person checked it (so a later
machine edit makes it unreviewed again). New strings need no extra step: added by machine, they start unreviewed.

## What is left to review

```sh
python3 tools/lang_coverage.py --summary                   # one line per file, "unreviewed N" at the end
python3 tools/lang_coverage.py --unreviewed --lang fr_fr fr # every unreviewed entry, its English and its text
python3 tools/lang_coverage.py --json                      # the same, for a script ("unreviewed" per file)
```

## Reviewing a language

[#translations on Horizon's Discord](https://discord.gg/playhorizon) is where a wrong string is reported: post the
language, where you saw it (screen, setting, launcher page), the current text and the better text. A maintainer or
agent changes the lang file with your wording and records the checked entries as reviewed:

```sh
python3 tools/lang_coverage.py --lang fr_fr --mark-reviewed horizon.options.foo horizon.options.bar
python3 tools/lang_coverage.py --lang fr --mark-reviewed --keys-file checked.txt   # one key per line
```

`--mark-reviewed` records the entries' present text, so change the text first, then mark it. It also drops entries the
file no longer has. A code that is both a game and a launcher file (`lmo`, `szl`) needs `--game-only` or
`--launcher-only`. Pull requests that only change translations take no label.

## Rules

- **Only a person who speaks the language clears a mark**: a wording quoted in
  the pull request from a #translations report. Never run `--mark-reviewed` on machine-written text, and never on
  text an AI tool rewrote, even when it reads well.
- A new launcher string still needs an entry in every launcher lang file (`launcher/src/i18n/tests.rs` checks it),
  and a new game string falls back to English where a language lacks it. A machine translation is fine for both: it
  starts unreviewed by itself.
- Keep placeholders as they are (`%s`, `%1$s` in the game, `{name}` in the launcher): `lang_coverage.py` reports a
  changed one, and `lang.rs`'s test fails on a bundled one. Both read
  templates the way the game's formatter does (`tests/fixtures/translation_templates.json` holds the cases they share).
- A game translation keeps what its English text allows; `lang.rs`'s
  test fails on a bundled one that doesn't (`tests/fixtures/translation_text_rules.json` holds the cases both read):
  - **formatting codes**: the same `§` codes as the English text, in the same order and as many (a `§` hides the
    character after it, any one; ASCII letters match without case), so no added colour, style or `§k` obfuscation;
  - **line breaks**: at most twice as many as the English text has, so none where it has none;
  - **length**: at most 4× the English length in characters or the English length + 80, whichever is more, and no
    token of more than 60 characters the game cannot wrap unless the English text has a longer one. A token is what
    lies between spaces and line breaks, the only places the game breaks a line (a no-break or ideographic space
    doesn't count); letters of a script written without spaces (Han, kana, Hangul syllables, Thai, Lao, Khmer,
    Myanmar) don't count towards it, everything else in it does, their marks and unassigned code points included;
  - **invisible characters**: none of these the English text lacks: zero-width space, word joiner, line and
    paragraph separators, byte order mark, soft hyphen, combining grapheme joiner, Mongolian vowel separator, Hangul
    fillers, interlinear annotation controls, tags, noncharacters and private-use characters. A variation selector
    (Mongolian ones included) only after a character. Joiners (U+200C, U+200D) and direction marks (U+200E, U+200F,
    U+061C) stay allowed;
  - **combining marks**: at most 4 in a row unless the English text has more, a joiner, emoji modifier or other
    format character or grapheme extender between them not ending the row (today's files stack at most 3);
  - **controls**: no control character but a line break, and a tab or a bidi control only where the English text
    has one; bidi embeddings, overrides and isolates close in order, and no more open than in the English text.
- Which characters are such letters, marks and extenders comes from `tools/lang_unicode_tables.json`, the one
  table both sides read. `tools/gen_lang_unicode_tables.py` writes it from three files of the Unicode Character
  Database (`UnicodeData.txt`, `Scripts.txt`, `auxiliary/GraphemeBreakProperty.txt`), which are not committed; the
  table records their version and SHA-256. To move to a newer Unicode, download those into an empty folder outside
  the repository, run `python3 -I tools/gen_lang_unicode_tables.py <the three paths>` and update the version the
  table test expects.
- One import takes back at most 3 review marks in a language, or 10% of those the sync recorded for it if that is
  more; a run that would take back more fails with the language named and writes nothing, since a partial approved
  export looks just like that. Only a run by hand with `allow_withdrawals` ticked passes `--allow-withdrawals` and
  lets a real bulk withdrawal through.

## How the first record was made

On 2026-11-09 every entry of every lang file was traced to the commit that last changed it (`git blame -M`). An entry
counts as written by a person, and went into the record, only when that commit:

- was not made under an agent's identity (`Ludovic Marie`, which his agents commit as, `Horizon agent`, `Claude`,
  bots) and is not a merge,
- has no AI co-author or AI mention in its message (Claude, Codex, GPT, Copilot, Cursor, Gemini, DeepSeek,
  opencode...),
- changed at most three non-English lang files,
- and is by an author whose lang changes, over the whole history, cover at most two languages (a person writes the
  one or two languages they speak; an author covering ten is a tool).

That kept 1,917 entries by nine contributors (Czech, German, Japanese, Brazilian Portuguese, Russian and Turkish).
The rule errs towards unreviewed: a wrong "unreviewed" costs a reviewer a glance, a wrong "reviewed" hides a bad
string. Everything else, about 197,000 entries, starts unreviewed.
