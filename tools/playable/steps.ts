/**
 * What each step is: what the world holds as it starts, what is pressed on which tick, and which lines of the
 * comparison it is judged on. Everything else is the runner's (`step.ts`), the same for every step.
 */
export type Step = {
  /** Console commands once the player stands in the world. `{u}` is the player's name. */
  setup?: string[];
  /** Ticks and what is pressed on them, in vanilla's key names. */
  press?: [number, string][];
  /** Console commands on a tick of the step, for what happens to the player meanwhile. */
  during?: [number, string][];
  /** How many ticks are watched from the first press. */
  ticks: number;
  /** `join`: everything sent until the player first reports where they stand. Otherwise what is sent and held while the step runs. */
  from?: "join";
};

const hold = (from: number, to: number, key: string): [number, string][] => [[from, `down:${key}`], [to, `up:${key}`]];

export const STEPS: Record<string, Step> = {
  join: { from: "join", ticks: 0 },
  spawn: { ticks: 40 },
  look: { press: [[1, "turn:100,0"], [3, "turn:0,200"], [5, "turn:-333,-50"]], ticks: 12 },
  move: { press: [...hold(1, 15, "key.forward"), ...hold(20, 22, "key.jump"), ...hold(36, 46, "key.sneak"), ...hold(38, 44, "key.left")], ticks: 60 },
  chop: {
    // A log at eye height, one block ahead: the player faces south.
    setup: ["tp {u} 0.5 -60 0.5 0 0", "setblock 0 -59 2 minecraft:oak_log"],
    press: hold(1, 80, "key.attack"), ticks: 110,
  },
  mine: {
    setup: ["tp {u} 0.5 -60 0.5 0 0", "setblock 0 -59 2 minecraft:stone", "item replace entity {u} hotbar.0 with minecraft:iron_pickaxe"],
    press: [[1, "click:key.hotbar.1"], ...hold(3, 30, "key.attack")], ticks: 60,
  },
  craft: {
    setup: ["item replace entity {u} hotbar.0 with minecraft:oak_log 4"],
    press: [[1, "click:key.inventory"], [20, "click:key.inventory"]], ticks: 30,
  },
  build: {
    setup: ["tp {u} 0.5 -60 0.5 0 45", "item replace entity {u} hotbar.0 with minecraft:cobblestone 16"],
    press: [[1, "click:key.hotbar.1"], [4, "click:key.use"], [14, "click:key.use"]], ticks: 30,
  },
  containers: {
    setup: ["tp {u} 0.5 -60 0.5 0 0", "setblock 0 -59 2 minecraft:chest[facing=north]"],
    press: [[2, "click:key.use"], [20, "click:key.escape"]], ticks: 35,
  },
  eat: {
    setup: ["item replace entity {u} hotbar.0 with minecraft:bread 4", "effect give {u} minecraft:hunger 3 200 true"],
    press: [[80, "click:key.hotbar.1"], ...hold(82, 125, "key.use")], ticks: 140,
  },
  sleep: {
    setup: ["time set midnight", "tp {u} 0.5 -60 0.5 0 45", "setblock 0 -60 1 minecraft:red_bed[facing=south,part=foot]", "setblock 0 -60 2 minecraft:red_bed[facing=south,part=head]"],
    press: [[2, "click:key.use"]], ticks: 140,
  },
  death: { during: [[5, "kill {u}"]], ticks: 40 },
  shield: {
    setup: ["item replace entity {u} weapon.offhand with minecraft:shield"],
    press: hold(5, 30, "key.use"), ticks: 45,
  },
  shoot: {
    setup: ["tp {u} 0.5 -60 0.5 0 -20", "item replace entity {u} hotbar.0 with minecraft:bow", "item replace entity {u} hotbar.1 with minecraft:arrow 8"],
    press: [[1, "click:key.hotbar.1"], ...hold(5, 30, "key.use")], ticks: 60,
  },
  potions: {
    setup: ["item replace entity {u} hotbar.0 with minecraft:potion[potion_contents={potion:\"minecraft:swiftness\"}]"],
    press: [[1, "click:key.hotbar.1"], ...hold(5, 45, "key.use")], ticks: 60,
  },
  totem: {
    setup: ["item replace entity {u} weapon.offhand with minecraft:totem_of_undying"],
    ticks: 40,
    during: [[5, "damage {u} 1000"]],
  },
  smelt: {
    setup: ["tp {u} 0.5 -60 0.5 0 0", "setblock 0 -59 2 minecraft:furnace[facing=north]{Items:[{Slot:0b,id:\"minecraft:raw_iron\",count:2},{Slot:1b,id:\"minecraft:coal\",count:1}]}"],
    press: [[2, "click:key.use"], [230, "click:key.escape"]], ticks: 240,
  },
  farm: {
    setup: ["tp {u} 0.5 -60 0.5 0 60", "setblock 0 -61 1 minecraft:farmland", "item replace entity {u} hotbar.0 with minecraft:wheat_seeds 4", "item replace entity {u} hotbar.1 with minecraft:bone_meal 4"],
    press: [[1, "click:key.hotbar.1"], [4, "click:key.use"], [14, "click:key.hotbar.2"], [18, "click:key.use"]], ticks: 35,
  },
  enchant: {
    setup: ["tp {u} 0.5 -60 0.5 0 0", "setblock 0 -59 2 minecraft:enchanting_table"],
    press: [[2, "click:key.use"], [20, "click:key.escape"]], ticks: 35,
  },
  brew: {
    setup: ["tp {u} 0.5 -60 0.5 0 0", "setblock 0 -59 2 minecraft:brewing_stand"],
    press: [[2, "click:key.use"], [20, "click:key.escape"]], ticks: 35,
  },
  anvil: {
    setup: ["tp {u} 0.5 -60 0.5 0 0", "setblock 0 -59 2 minecraft:anvil"],
    press: [[2, "click:key.use"], [20, "click:key.escape"]], ticks: 35,
  },
  respawn: {
    during: [[5, "kill {u}"]],
    // A jump and a click beside the button do nothing; then the click on Respawn.
    press: [...hold(40, 42, "key.jump"), [44, "cursor:20,20"], [45, "click:key.attack"], [50, "cursor:426,284"], [52, "click:key.attack"]], ticks: 80,
  },
  fight: {
    setup: ["tp {u} 0.5 -60 0.5 0 0", "summon minecraft:husk 0.5 -60 2.5 {NoAI:1b}", "item replace entity {u} hotbar.0 with minecraft:iron_sword"],
    press: [[1, "click:key.hotbar.1"], [20, "click:key.attack"], [23, "click:key.attack"], [50, "click:key.attack"]], ticks: 70,
  },
  breed: {
    setup: ["tp {u} 0.5 -60 0.5 0 30", "summon minecraft:cow 0.5 -60 2.5 {NoAI:1b}", "item replace entity {u} hotbar.0 with minecraft:wheat 4"],
    press: [[1, "click:key.hotbar.1"], [10, "click:key.use"], [20, "click:key.use"]], ticks: 40,
  },
  trade: {
    setup: ["tp {u} 0.5 -60 0.5 0 0", "summon minecraft:villager 0.5 -60 2.5 {NoAI:1b,VillagerData:{profession:\"minecraft:farmer\",level:2,type:\"minecraft:plains\"}}"],
    press: [[10, "click:key.use"], [30, "click:key.escape"]], ticks: 45,
  },
  boat: {
    setup: ["tp {u} 0.5 -60 0.5 0 45", "item replace entity {u} hotbar.0 with minecraft:oak_boat"],
    press: [[1, "click:key.hotbar.1"], [5, "click:key.use"], [20, "click:key.use"], ...hold(30, 50, "key.forward"), ...hold(55, 57, "key.sneak")], ticks: 75,
  },
  chat: {
    during: [[3, "say hello there"], [6, "tellraw {u} {\"text\":\"told\",\"color\":\"red\"}"], [9, "title {u} title {\"text\":\"big\"}"]],
    ticks: 30,
  },
};
