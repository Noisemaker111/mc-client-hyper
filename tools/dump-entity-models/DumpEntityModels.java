import java.io.PrintStream;
import java.lang.reflect.Field;
import java.util.ArrayList;
import java.util.List;
import java.util.Map;
import net.minecraft.SharedConstants;
import net.minecraft.client.animation.AnimationChannel;
import net.minecraft.client.animation.AnimationDefinition;
import net.minecraft.client.model.geom.LayerDefinitions;
import net.minecraft.client.model.geom.ModelPart;
import net.minecraft.server.Bootstrap;

/** Vanilla's baked model layers, every part with its pose and polygons, written as Blood. */
public final class DumpEntityModels {
    static final String[] LAYERS = {
        "silverfish", "endermite", "blaze", "phantom", "vex", "guardian", "strider", "hoglin", "ghast",
        "magma_cube", "wither", "shulker", "piglin", "piglin_brute", "zombified_piglin", "squid", "glow_squid",
        "wolf", "cat", "ocelot", "fox", "goat", "rabbit", "bee", "llama", "llama#decor",
        "villager", "wandering_trader", "witch", "pillager", "vindicator", "evoker", "illusioner",
        "dolphin", "cod", "salmon", "tadpole", "turtle", "tropical_fish_small", "tropical_fish_large",
        "tropical_fish_small#pattern", "tropical_fish_large#pattern",
        "allay", "enderman", "warden",
        "horse", "donkey", "skeleton_horse", "zombie_horse", "horse_armor",
        "slime", "slime#outer", "parrot", "armor_stand", "axolotl", "bogged", "pufferfish_small", "pufferfish_medium", "pufferfish_big", "player", "player_slim", "frog", "bat", "sniffer", "creeper", "creeper#armor", "ravager", "camel", "armadillo", "wind_charge", "llama_spit", "shulker_bullet", "breeze", "breeze_wind", "ender_dragon", "minecart", "wither#armor", "wolf_armor", "pig#saddle", "boat/oak", "chest_boat/oak", "boat/bamboo", "chest_boat/bamboo",
        "zombie#inner_armor", "zombie#outer_armor", "husk#inner_armor", "husk#outer_armor", "drowned#inner_armor", "drowned#outer_armor", "zombie_villager#inner_armor", "zombie_villager#outer_armor", "giant#inner_armor", "giant#outer_armor", "piglin#inner_armor", "piglin#outer_armor", "piglin_brute#inner_armor", "piglin_brute#outer_armor", "zombified_piglin#inner_armor", "zombified_piglin#outer_armor", "skeleton#inner_armor", "skeleton#outer_armor", "stray#inner_armor", "stray#outer_armor", "wither_skeleton#inner_armor", "wither_skeleton#outer_armor", "armor_stand#inner_armor", "armor_stand#outer_armor", "player#inner_armor", "player#outer_armor", "player_slim#inner_armor", "player_slim#outer_armor",
        "cow", "mooshroom", "pig", "sheep", "sheep#fur", "chicken", "polar_bear", "panda", "spider", "cave_spider", "iron_golem", "snow_golem",
    };

    /** The keyframe animations the client plays, as `client/animation` defines them. */
    static final String[] ANIMATIONS = { "Frog.FROG_WALK", "Frog.FROG_SWIM", "Frog.FROG_IDLE_WATER",
        "Frog.FROG_JUMP", "Frog.FROG_CROAK", "Frog.FROG_TONGUE",
        "Sniffer.SNIFFER_SNIFF_SEARCH", "Sniffer.SNIFFER_DIG", "Sniffer.SNIFFER_LONGSNIFF", "Sniffer.SNIFFER_STAND_UP", "Sniffer.SNIFFER_HAPPY", "Sniffer.SNIFFER_SNIFFSNIFF",
        "Breeze.SHOOT", "Breeze.SLIDE", "Breeze.SLIDE_BACK", "Breeze.JUMP", "Camel.CAMEL_WALK", "Camel.CAMEL_SIT", "Camel.CAMEL_SIT_POSE", "Camel.CAMEL_STANDUP", "Camel.CAMEL_DASH", "Camel.CAMEL_IDLE", "Armadillo.ARMADILLO_WALK", "Armadillo.ARMADILLO_ROLL_OUT", "Armadillo.ARMADILLO_ROLL_UP", "Bat.BAT_FLYING", "Bat.BAT_RESTING", "Sniffer.SNIFFER_WALK", "Sniffer.BABY_TRANSFORM", "Warden.WARDEN_ATTACK", "Warden.WARDEN_SONIC_BOOM", "Warden.WARDEN_DIG", "Warden.WARDEN_EMERGE", "Warden.WARDEN_ROAR", "Warden.WARDEN_SNIFF" };

    static Object get(Object of, String name) throws Exception {
        Field f = of.getClass().getDeclaredField(name);
        f.setAccessible(true);
        return f.get(of);
    }

    record Part(String name, int parent, ModelPart part) {}

    static void walk(String name, int parent, ModelPart part, List<Part> out) throws Exception {
        int me = out.size();
        out.add(new Part(name, parent, part));
        @SuppressWarnings("unchecked") var children = (Map<String, ModelPart>) get(part, "children");
        // In the map's own order, as `ModelPart.render` draws them: coincident faces show the later one.
        for (var child : children.entrySet()) walk(child.getKey(), me, child.getValue(), out);
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var roots = LayerDefinitions.createRoots();
        var names = new StringBuilder();
        var poses = new StringBuilder();
        var quads = new StringBuilder();
        var layers = new StringBuilder();
        var constants = new StringBuilder();
        int parts = 0, quad = 0;
        for (int l = 0; l < LAYERS.length; l++) {
            String want = "minecraft:" + (LAYERS[l].contains("#") ? LAYERS[l] : LAYERS[l] + "#main");
            ModelPart root = null;
            for (var e : roots.entrySet()) if (e.getKey().toString().equals(want)) root = e.getValue().bakeRoot();
            if (root == null) throw new IllegalStateException("no layer " + want);
            var list = new ArrayList<Part>();
            walk("root", -1, root, list);
            constants.append("pub const MODEL_").append(LAYERS[l].toUpperCase().replace('#', '_').replace('/', '_')).append(": u64 = ").append(l).append("u64\n");
            layers.append("    (").append(parts).append("u32, ").append(list.size()).append("u32),\n");
            for (Part p : list) {
                int first = quad;
                for (Object cube : (List<?>) get(p.part, "cubes")) {
                    for (Object polygon : (Object[]) get(cube, "polygons")) {
                        for (Object vertex : (Object[]) get(polygon, "vertices")) {
                            var at = (org.joml.Vector3f) get(vertex, "pos");
                            for (float v : new float[] { at.x / 16f, at.y / 16f, at.z / 16f, (float) get(vertex, "u"), (float) get(vertex, "v") })
                                quads.append(v).append("f32, ");
                        }
                        quads.append('\n');
                        quad++;
                    }
                }
                ModelPart m = p.part;
                names.append("    \"").append(p.name).append("\",\n");
                poses.append("    (").append(p.parent).append("i32, ").append(m.x).append("f32, ").append(m.y).append("f32, ").append(m.z).append("f32, ")
                    .append(m.xRot).append("f32, ").append(m.yRot).append("f32, ").append(m.zRot).append("f32, ").append(first).append("u32, ").append(quad - first).append("u32),\n");
                parts++;
            }
        }
        var clips = new StringBuilder();
        var channels = new StringBuilder();
        var keys = new StringBuilder();
        int channel = 0, key = 0;
        for (int a = 0; a < ANIMATIONS.length; a++) {
            String[] named = ANIMATIONS[a].split("\\.");
            var clip = (AnimationDefinition) Class.forName("net.minecraft.client.animation.definitions." + named[0] + "Animation").getField(named[1]).get(null);
            int first = channel;
            for (var bone : new java.util.TreeMap<>(clip.boneAnimations()).entrySet()) {
                for (AnimationChannel c : bone.getValue()) {
                    int target = c.target() == AnimationChannel.Targets.POSITION ? 0 : c.target() == AnimationChannel.Targets.ROTATION ? 1 : c.target() == AnimationChannel.Targets.SCALE ? 2 : -1;
                    if (target < 0) throw new IllegalStateException(ANIMATIONS[a] + " has an unknown channel on " + bone.getKey());
                    channels.append("    (\"").append(bone.getKey()).append("\", ").append(target).append("u8, ").append(key).append("u32, ").append(c.keyframes().length).append("u32),\n");
                    for (var k : c.keyframes()) {
                        keys.append("    (").append(k.timestamp()).append("f32, ").append(k.target().x()).append("f32, ").append(k.target().y()).append("f32, ").append(k.target().z())
                            .append("f32, ").append(k.interpolation() == AnimationChannel.Interpolations.CATMULLROM).append("),\n");
                        key++;
                    }
                    channel++;
                }
            }
            constants.append("pub const ANIM_").append(named[1]).append(": u64 = ").append(a).append("u64\n");
            clips.append("    (").append(clip.lengthInSeconds()).append("f32, ").append(clip.looping()).append(", ").append(first).append("u32, ").append(channel - first).append("u32),\n");
        }
        try (var out = new PrintStream(args[0])) {
            out.println("/// Animations: (seconds, looping, channels), channels (bone, 0 moves, 1 turns or 2 grows, keys) and keys (time, x, y, z,");
            out.println("/// whether the curve into it is a Catmull-Rom spline).");
            out.println("/// Generated by `tools/dump-entity-models` from Minecraft 1.21.1's own `LayerDefinitions`: each model's");
            out.println("/// parts (parent, pose in pixels, turns, quads) and quads (four corners of x, y, z in blocks and u, v).");
            out.println("namespace voxel_client\n");
            out.println(constants);
            out.println("priv const MODEL_LAYER_PARTS: [(u32, u32); " + LAYERS.length + "] = [\n" + layers + "]\n");
            out.println("priv const MODEL_PART_NAMES: [str; " + parts + "] = [\n" + names + "]\n");
            out.println("priv const MODEL_PARTS: [(i32, f32, f32, f32, f32, f32, f32, u32, u32); " + parts + "] = [\n" + poses + "]\n");
            out.println("priv const MODEL_QUADS: [f32; " + quad * 20 + "] = [\n" + quads + "]\n");
            out.println("priv const MODEL_ANIMS: [(f32, bool, u32, u32); " + ANIMATIONS.length + "] = [\n" + clips + "]\n");
            out.println("priv const ANIM_CHANNELS: [(str, u8, u32, u32); " + channel + "] = [\n" + channels + "]\n");
            out.println("priv const ANIM_KEYS: [(f32, f32, f32, f32, bool); " + key + "] = [\n" + keys + "]");
        }
        System.exit(0);
    }
}
