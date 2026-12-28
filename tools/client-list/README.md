# Everything the client does

`list.tsv.gz` is every packet, renderer, model, layer, particle, block (as it is drawn, lit, pushed and heard), block picture, level event, sound, music and ambience rule, dimension effect, fog and light rule, key, option, predicted action, movement rule, screen and pack kind of the 1.21.1 client. `AskList.java` reads it from vanilla's own classes and files, so nothing is on it, or off it, by hand.

```
bun tools/client-list/list.ts                      # totals by kind (runs the scorer's number families first, about 2 min)
bun tools/client-list/list.ts "fog rule"           # one kind: what is missing, what differs, what vanilla is not asked yet
bun tools/client-list/list.ts --nether-end         # only the Nether, the End and caves
bun tools/client-list/list.ts --scores f.json      # reuse `bun truth-pack/score.ts --family ... --json` output
bash tools/client-list/ask.sh                      # rewrite the list from vanilla; needs no game
```

**Proven** means the scorer asked vanilla about that thing and every answer of ours equals it. **There** means our sources have it: a `@derived` note names the vanilla function, the client uses the name or packet number, or a check of it passes. It says somebody wrote it, not that it is right. After every merge `warm.yml` adds the totals to the `client-list` branch.

`reasons.tsv` says why a thing that is not there stays so (`kind`, `name`, reason). It moves no count; a kind's listing shows it.
