import net.minecraft.client.sounds.*;
import com.mojang.authlib.GameProfile;
import com.mojang.blaze3d.vertex.PoseStack;
import com.mojang.blaze3d.vertex.VertexConsumer;
import com.mojang.blaze3d.vertex.VertexFormat;
import com.mojang.datafixers.util.Pair;
import io.netty.buffer.ByteBuf;
import io.netty.buffer.Unpooled;
import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.function.Consumer;
import java.util.zip.GZIPOutputStream;
import net.minecraft.client.multiplayer.*;
import net.minecraft.client.player.RemotePlayer;
import net.minecraft.client.renderer.*;
import net.minecraft.client.renderer.block.BlockRenderDispatcher;
import net.minecraft.client.renderer.blockentity.BlockEntityRenderDispatcher;
import net.minecraft.client.renderer.entity.EntityRenderDispatcher;
import net.minecraft.client.renderer.entity.ItemRenderer;
import net.minecraft.client.renderer.entity.NoopRenderer;
import net.minecraft.client.renderer.texture.TextureAtlas;
import net.minecraft.client.renderer.texture.TextureAtlasSprite;
import net.minecraft.client.resources.model.AtlasSet;
import net.minecraft.client.resources.model.ModelManager;
import net.minecraft.core.*;
import net.minecraft.core.component.DataComponents;
import net.minecraft.core.particles.ParticleOptions;
import net.minecraft.core.registries.*;
import net.minecraft.network.RegistryFriendlyByteBuf;
import net.minecraft.network.protocol.Packet;
import net.minecraft.network.protocol.game.*;
import net.minecraft.network.syncher.*;
import net.minecraft.resources.*;
import net.minecraft.server.level.ServerEntity;
import net.minecraft.server.packs.PackType;
import net.minecraft.server.packs.repository.ServerPacksSource;
import net.minecraft.server.packs.resources.MultiPackResourceManager;
import net.minecraft.sounds.*;
import net.minecraft.world.Difficulty;
import net.minecraft.world.entity.*;
import net.minecraft.world.entity.decoration.*;
import net.minecraft.world.entity.item.*;
import net.minecraft.world.entity.player.Player;
import net.minecraft.world.item.*;
import net.minecraft.world.item.component.DyedItemColor;
import net.minecraft.world.level.Level;
import net.minecraft.world.level.LightLayer;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.dimension.BuiltinDimensionTypes;
import net.minecraft.world.level.dimension.DimensionType;
import net.minecraft.world.level.material.*;
import net.minecraft.util.profiling.InactiveProfiler;

/** What the game has of each kind of file once resource packs lie over its own: which pack's file counts, which are added, and which are taken away. */
final class Packed {
    /** The kinds of file the client's list names, each a folder or a file of `assets/minecraft`. */
    static final String[] KINDS = { "atlases", "blockstates", "font", "font/include", "gpu_warnlist.json", "lang", "models/block", "models/item", "particles", "regional_compliancies.json", "shaders/core", "shaders/include", "shaders/post", "shaders/program", "sounds", "sounds.json", "texts", "textures/block", "textures/colormap", "textures/effect", "textures/entity", "textures/environment", "textures/font", "textures/gui", "textures/item", "textures/map", "textures/misc", "textures/mob_effect", "textures/models", "textures/painting", "textures/particle", "textures/trims" };
    static final Path AT = Path.of("packs");

    public static void main(String[] args) throws Exception {
        net.minecraft.SharedConstants.tryDetectVersion(); net.minecraft.server.Bootstrap.bootStrap();
        Files.createDirectories(AT);
        var jar = new net.minecraft.server.packs.FilePackResources.FileResourcesSupplier(Path.of(args[1], "client.jar")).openPrimary(place("vanilla"));
        var alone = new MultiPackResourceManager(PackType.CLIENT_RESOURCES, List.of(jar));

        // Packs that each do one thing to every kind: to its first file, its second, and so on.
        var replaces = new TreeMap<String, String>(); var takes = new ArrayList<String>(); var over = new TreeMap<String, String>(); var broken = new TreeMap<String, String>();
        var twice = new TreeMap<String, String>(); var last = new TreeMap<String, String>();
        var why = new TreeMap<String, String>();
        for (String kind : KINDS) {
            if (kind.equals("lang")) continue;
            boolean one = kind.contains(".");
            var has = listed(alone, kind).keySet();
            List<String> own = one ? List.of(kind) : has.stream().filter(p -> !p.endsWith(".mcmeta")).toList();
            String end = one ? "" : own.isEmpty() ? ".ogg" : own.get(0).substring(own.get(0).lastIndexOf('.'));
            String[] does = { "a pack replaces", "a pack takes away", "a pack's part for this version replaces", "a pack without its card is left out", "the higher of two packs counts" };
            for (int i = 0; i < does.length && i < own.size(); i++) {
                String path = own.get(i);
                if (why.putIfAbsent(path, does[i]) != null) continue;
                String text = "{\"" + does[i] + "\":\"" + path + "\"}";
                switch (i) {
                    case 0 -> replaces.put("assets/minecraft/" + path, text);
                    case 1 -> takes.add(path);
                    case 2 -> { over.put("newer/assets/minecraft/" + path, text); over.put("too_new/assets/minecraft/" + path, "{}"); }
                    case 3 -> broken.put("assets/minecraft/" + path, text);
                    case 4 -> { twice.put("assets/minecraft/" + path, "{\"lower\":1}"); last.put("assets/minecraft/" + path, text); }
                }
            }
            if (one) continue;
            // What goes with a picture (how it moves, how it stretches) counts only from its own pack or one above.
            for (String path : own) if (has.contains(path + ".mcmeta") && !why.containsKey(path)) {
                replaces.put("assets/minecraft/" + path, "{\"bare\":1}"); why.put(path, "a pack replaces"); why.put(path + ".mcmeta", "a pack's picture without its card is still");
                break;
            }
            String added = kind + "/of_a_pack" + end, deeper = kind + "/deeper/of_a_pack" + end, shouted = kind + "/Of_A_Pack" + end;
            replaces.put("assets/minecraft/" + added, "{\"added\":1}"); why.put(added, "a pack adds");
            replaces.put("assets/minecraft/" + deeper, "{\"deeper\":1}"); why.put(deeper, "a pack adds in a folder of its own");
            replaces.put("assets/minecraft/" + shouted, "{}"); why.put(shouted, "a name with capitals is left out");
            replaces.put("assets/of_a_pack/" + added, "{\"space\":1}"); why.put("of_a_pack:" + added, "a pack adds in a name space of its own");
        }
        var english = new TreeMap<>(words(alone)); var keys = List.copyOf(english.keySet());
        replaces.put("assets/minecraft/lang/en_us.json", "{\"" + keys.get(0) + "\":\"replaced \u00e9 \u2603\",\"of.a.pack\":\"added %s\",\"of.a.pack.number\":\"%1$.2f of %d\"}");
        why.put(keys.get(0), "a pack replaces"); why.put("of.a.pack", "a pack adds"); why.put("of.a.pack.number", "number formats become words");
        over.put("newer/assets/minecraft/lang/en_us.json", "{\"" + keys.get(2) + "\":\"newer\"}"); why.put(keys.get(2), "a pack's part for this version replaces");
        broken.put("assets/minecraft/lang/en_us.json", "{\"" + keys.get(3) + "\":\"broken\"}"); why.put(keys.get(3), "a pack without its card is left out");
        twice.put("assets/minecraft/lang/en_us.json", "{\"" + keys.get(4) + "\":\"lower\"}"); last.put("assets/minecraft/lang/en_us.json", "{\"" + keys.get(4) + "\":\"higher\"}"); why.put(keys.get(4), "the higher of two packs counts");

        String card = "\"pack\":{\"pack_format\":34,\"description\":\"asked\"}";
        replaces.put("pack.mcmeta", "{" + card + "}"); twice.put("pack.mcmeta", "{" + card + "}"); last.put("pack.mcmeta", "{\"pack\":{\"pack_format\":15,\"description\":\"older\"}}");
        broken.put("pack.mcmeta", "{\"pack\":{\"description\":\"no version\"}}");
        over.put("pack.mcmeta", "{" + card + ",\"overlays\":{\"entries\":[{\"formats\":[30,40],\"directory\":\"newer\"},{\"formats\":[90,99],\"directory\":\"too_new\"}]}}");
        var filters = new StringJoiner(","); for (String path : takes) filters.add("{\"namespace\":\"minecraft\",\"path\":\"" + path.replace(".", "\\\\.") + "\"}");
        var filter = new TreeMap<>(Map.of("pack.mcmeta", "{" + card + ",\"filter\":{\"block\":[" + filters + "]}}"));

        var packs = new ArrayList<byte[]>(); var open = new ArrayList<net.minecraft.server.packs.PackResources>(List.of(jar));
        int n = 0;
        for (var what : List.of(replaces, filter, over, broken, twice, last)) {
            Path at = AT.resolve(n++ + ".zip");
            try (var zip = new java.util.zip.ZipOutputStream(Files.newOutputStream(at))) {
                for (var e : what.entrySet()) { var entry = new java.util.zip.ZipEntry(e.getKey()); entry.setTime(0); zip.putNextEntry(entry); zip.write(e.getValue().getBytes("UTF-8")); }
            }
            packs.add(Files.readAllBytes(at));
            var pack = net.minecraft.server.packs.repository.Pack.readMetaAndCreate(place("file/" + at.getFileName()), new net.minecraft.server.packs.FilePackResources.FileResourcesSupplier(at), PackType.CLIENT_RESOURCES, new net.minecraft.server.packs.PackSelectionConfig(false, net.minecraft.server.packs.repository.Pack.Position.TOP, false));
            if (pack != null) open.add(pack.open());
            System.out.println("pack " + at.getFileName() + (pack == null ? " is not listed" : " is " + pack.getCompatibility()));
        }
        var under = new MultiPackResourceManager(PackType.CLIENT_RESOURCES, open);

        var asks = new ByteArrayOutputStream(); var asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); var said = new DataOutputStream(says);
        asked.writeByte(packs.size()); for (byte[] p : packs) { asked.writeInt(p.length); asked.write(p); }
        asked.writeByte(KINDS.length); said.writeByte(KINDS.length);
        for (String kind : KINDS) {
            asked.writeUTF(kind); said.writeUTF(kind);
            var before = held(alone, kind); var after = held(under, kind);
            said.writeInt(before.size()); for (var e : before.entrySet()) { said.writeUTF(e.getKey()); said.write(e.getValue()); }
            // What packs did: each file that is otherwise than before, and each that a pack tried to change and could not.
            var changed = new TreeSet<String>();
            for (String path : after.keySet()) if (!Arrays.equals(before.get(path), after.get(path))) changed.add(path);
            for (String path : before.keySet()) if (!after.containsKey(path)) changed.add(path);
            for (String path : why.keySet()) if (kind.equals("lang") ? !path.contains("/") && !KIND_FILES.contains(path) : path.substring(path.indexOf(':') + 1).startsWith(kind + "/") || path.equals(kind)) changed.add(path);
            said.writeInt(changed.size());
            for (String path : changed) {
                if (path.endsWith(".mcmeta") && why.containsKey(path.substring(0, path.length() - 7))) why.putIfAbsent(path, "a pack's picture without its card is still");
                if (!why.containsKey(path)) throw new IllegalStateException(kind + " has " + path + " otherwise and no pack touched it");
                said.writeUTF(path); said.writeUTF(why.get(path)); said.writeBoolean(after.containsKey(path)); if (after.containsKey(path)) said.write(after.get(path));
            }
            System.out.println(kind + ": " + before.size() + " held, " + changed.size() + " touched");
        }
        AskEntities.write(Path.of(args[0], "packs.asked.gz"), asks); AskEntities.write(Path.of(args[0], "packs.said.gz"), says);
        Sent.ask(Path.of(args[0]));
        System.exit(0);
    }

    static final Set<String> KIND_FILES = Set.of("gpu_warnlist.json", "regional_compliancies.json", "sounds.json");
    static net.minecraft.server.packs.PackLocationInfo place(String id) { return new net.minecraft.server.packs.PackLocationInfo(id, net.minecraft.network.chat.Component.literal(id), net.minecraft.server.packs.repository.PackSource.DEFAULT, Optional.empty()); }
    static String name(ResourceLocation at) { return at.getNamespace().equals("minecraft") ? at.getPath() : at.toString(); }
    static Map<String, net.minecraft.server.packs.resources.Resource> listed(MultiPackResourceManager all, String kind) throws IOException {
        var out = new TreeMap<String, net.minecraft.server.packs.resources.Resource>();
        if (kind.contains(".")) all.getResource(ResourceLocation.withDefaultNamespace(kind)).ifPresent(r -> out.put(kind, r));
        else for (var e : all.listResources(kind, at -> true).entrySet()) {
            out.put(name(e.getKey()), e.getValue());
            var card = e.getKey().withSuffix(".mcmeta");
            if (e.getValue().metadata() != net.minecraft.server.packs.resources.ResourceMetadata.EMPTY) out.put(name(card), all.getResource(card).get());
        }
        return out;
    }
    static Map<String, String> words(MultiPackResourceManager all) throws Exception { return (Map<String, String>) Vanilla.get(net.minecraft.client.resources.language.ClientLanguage.loadFrom(all, List.of("en_us"), false), net.minecraft.client.resources.language.ClientLanguage.class, "storage"); }
    /** How long each is, and the start of its SHA-1. English is held as words, not as a file. */
    static TreeMap<String, byte[]> held(MultiPackResourceManager all, String kind) throws Exception {
        var out = new TreeMap<String, byte[]>();
        if (kind.equals("lang")) for (var e : words(all).entrySet()) out.put(e.getKey(), sum(e.getValue().getBytes("UTF-8")));
        else for (var e : listed(all, kind).entrySet()) try (var in = e.getValue().open()) { out.put(e.getKey(), sum(in.readAllBytes())); }
        return out;
    }
    static byte[] sum(byte[] b) throws Exception { return java.nio.ByteBuffer.allocate(12).putInt(b.length).put(java.security.MessageDigest.getInstance("SHA-1").digest(b), 0, 8).array(); }
}

/** What data packs made, as a server sends it to whoever joins, and what the game then holds of it: every kind, in order, with its value written out as its own codec writes it. */
final class Sent {
    static void ask(Path to) throws Exception {
        var data = new MultiPackResourceManager(PackType.SERVER_DATA, List.of(ServerPacksSource.createVanillaPackSource()));
        var layers = net.minecraft.server.RegistryLayer.createRegistryAccess();
        var before = layers.getAccessForLoading(net.minecraft.server.RegistryLayer.WORLDGEN);
        var server = layers.replaceFrom(net.minecraft.server.RegistryLayer.WORLDGEN, RegistryDataLoader.load(data, before, RegistryDataLoader.WORLDGEN_REGISTRIES)).compositeAccess();
        var asks = new ByteArrayOutputStream(); var asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); var said = new DataOutputStream(says);
        // Known to share no packs, as this client says it does, a server sends every value whole.
        var plain = new LinkedHashMap<ResourceKey<? extends Registry<?>>, List<RegistrySynchronization.PackedRegistryEntry>>();
        RegistrySynchronization.packRegistries(server.createSerializationContext(net.minecraft.nbt.NbtOps.INSTANCE), server, Set.of(), plain::put);
        // Then another server, with a thing of its own in every kind and all of it the other way round.
        var other = new LinkedHashMap<ResourceKey<? extends Registry<?>>, List<RegistrySynchronization.PackedRegistryEntry>>();
        plain.forEach((kind, all) -> {
            var turned = new ArrayList<>(all); Collections.reverse(turned);
            turned.add(1, new RegistrySynchronization.PackedRegistryEntry(ResourceLocation.fromNamespaceAndPath("of_a_pack", "added"), all.get(0).data()));
            other.put(kind, turned);
        });
        var servers = List.of(plain, other);
        asked.writeByte(servers.size()); said.writeByte(servers.size());
        for (var sent : servers) {
            asked.writeByte(sent.size()); said.writeByte(sent.size());
            for (var e : sent.entrySet()) {
                var b = Unpooled.buffer();
                net.minecraft.network.protocol.configuration.ClientboundRegistryDataPacket.STREAM_CODEC.encode(new net.minecraft.network.FriendlyByteBuf(b), new net.minecraft.network.protocol.configuration.ClientboundRegistryDataPacket(e.getKey(), e.getValue()));
                asked.writeUTF(e.getKey().location().getPath()); asked.writeInt(b.readableBytes()); b.readBytes(asked, b.readableBytes());
            }
            var held = RegistryDataLoader.load(sent, data, before, RegistryDataLoader.SYNCHRONIZED_REGISTRIES);
            var all = new RegistryAccess.ImmutableRegistryAccess(java.util.stream.Stream.concat(before.registries(), held.registries()));
            for (var kind : sent.keySet()) for (var of : RegistryDataLoader.SYNCHRONIZED_REGISTRIES) if (of.key().equals(kind)) hold(said, all, of);
        }
        AskEntities.write(to.resolve("registries.asked.gz"), asks); AskEntities.write(to.resolve("registries.said.gz"), says);
    }
    private static <T> void hold(DataOutputStream said, RegistryAccess all, RegistryDataLoader.RegistryData<T> of) throws IOException {
        var held = all.registryOrThrow(of.key()); var ops = all.createSerializationContext(net.minecraft.nbt.NbtOps.INSTANCE);
        said.writeUTF(of.key().location().getPath()); said.writeInt(held.size());
        for (T one : held) { // in the order of their numbers
            said.writeUTF(held.getKey(one).toString());
            byte[] text = written(of.elementCodec().encodeStart(ops, one).getOrThrow()).getBytes("UTF-8");
            said.writeInt(text.length); said.write(text);
        }
        System.out.println(of.key().location() + ": " + held.size() + " held");
    }
    /** As JSON, numbers of every width alike. */
    private static String written(net.minecraft.nbt.Tag t) {
        return switch (t) {
            case net.minecraft.nbt.CompoundTag c -> { var out = new StringJoiner(",", "{", "}"); for (String k : new TreeSet<>(c.getAllKeys())) out.add(new com.google.gson.JsonPrimitive(k) + ":" + written(c.get(k))); yield out.toString(); }
            case net.minecraft.nbt.CollectionTag<?> l -> { var out = new StringJoiner(",", "[", "]"); for (var one : l) out.add(written(one)); yield out.toString(); }
            case net.minecraft.nbt.NumericTag n -> n instanceof net.minecraft.nbt.LongTag ? Long.toString(n.getAsLong()) : Double.toString(n.getAsDouble());
            default -> new com.google.gson.JsonPrimitive(t.getAsString()).toString();
        };
    }
}
