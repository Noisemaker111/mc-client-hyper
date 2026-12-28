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

/** Every sound event there is, played through vanilla's own engine: which of its files luck picks, and what the sound card is told of it. */
final class Played {
    /** The game's files that are not in its jar, by name: only which sounds there are is read, so the others stand empty. */
    record Held(Path game, Set<String> names) implements net.minecraft.server.packs.PackResources {
        public net.minecraft.server.packs.resources.IoSupplier<InputStream> getRootResource(String... p) { return null; }
        public net.minecraft.server.packs.resources.IoSupplier<InputStream> getResource(PackType t, ResourceLocation at) {
            String name = at.getNamespace() + "/" + at.getPath();
            return name.equals("minecraft/sounds.json") ? () -> open() : names.contains(name) ? InputStream::nullInputStream : null;
        }
        InputStream open() throws IOException { return java.nio.file.Files.newInputStream(game.resolve("sounds.json")); }
        public void listResources(PackType t, String space, String folder, ResourceOutput out) {
            for (String n : names) if (n.startsWith(space + "/" + folder + "/")) out.accept(ResourceLocation.fromNamespaceAndPath(space, n.substring(space.length() + 1)), InputStream::nullInputStream);
        }
        public Set<String> getNamespaces(PackType t) { return Set.of("minecraft"); }
        public <T> T getMetadataSection(net.minecraft.server.packs.metadata.MetadataSectionSerializer<T> s) { return null; }
        public net.minecraft.server.packs.PackLocationInfo location() { return new net.minecraft.server.packs.PackLocationInfo("files", net.minecraft.network.chat.Component.literal("files"), net.minecraft.server.packs.repository.PackSource.BUILT_IN, Optional.empty()); }
        public void close() {}
    }
    static com.mojang.blaze3d.audio.Library.Pool pool;
    static final class Card extends com.mojang.blaze3d.audio.Library {
        @Override public com.mojang.blaze3d.audio.Channel acquireChannel(Pool of) { pool = of; return (com.mojang.blaze3d.audio.Channel) Vanilla.call(com.mojang.blaze3d.audio.Channel.class, null, "create"); }
        @Override public com.mojang.blaze3d.audio.Listener getListener() { return new com.mojang.blaze3d.audio.Listener(); }
    }
    /** No file is ever ready, and nothing waits for one. */
    static final class Unread extends net.minecraft.client.sounds.SoundBufferLibrary {
        Unread() { super(null); }
        @Override public java.util.concurrent.CompletableFuture<com.mojang.blaze3d.audio.SoundBuffer> getCompleteBuffer(ResourceLocation at) { return new java.util.concurrent.CompletableFuture<>(); }
        @Override public java.util.concurrent.CompletableFuture<AudioStream> getStream(ResourceLocation at, boolean again) { return new java.util.concurrent.CompletableFuture<>(); }
    }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        Path game = Path.of(args[1]);
        var names = new TreeSet<String>();
        try (var in = java.nio.file.Files.newBufferedReader(game.resolve("assets.json"))) { names.addAll(com.google.gson.JsonParser.parseReader(in).getAsJsonObject().getAsJsonObject("objects").keySet()); }
        var files = new MultiPackResourceManager(PackType.CLIENT_RESOURCES, List.of(new Held(game, names)));
        Class<?> M = net.minecraft.client.sounds.SoundManager.class, E = SoundEngine.class;
        var manager = Vanilla.blank(net.minecraft.client.sounds.SoundManager.class);
        var ready = Vanilla.call(M, manager, "prepare", files, InactiveProfiler.INSTANCE);
        Vanilla.set(manager, M, "registry", Vanilla.get(ready, ready.getClass(), "registry"));
        var engine = new SoundEngine(manager, Vanilla.minecraft.options, files);
        var card = new Card();
        Vanilla.set(engine, E, "library", card); Vanilla.set(engine, E, "listener", card.getListener());
        Vanilla.set(engine, E, "channelAccess", new ChannelAccess(card, Runnable::run)); Vanilla.set(engine, E, "soundBuffers", new Unread());
        Vanilla.UNSAFE.putBoolean(engine, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(E, "loaded")), true);

        float[][] cues = { { 1, 1 }, { 0.3f, 0.8f }, { 4, 1.7f }, { 1.5f, 0.3f }, { 0.5f, 2.6f }, { 0.01f, 0.5f }, { 1, 2 }, { 16, 1 } };
        var asked = new ByteArrayOutputStream(); var q = new DataOutputStream(asked);
        var said = new ByteArrayOutputStream(); var o = new DataOutputStream(said);
        int tries = 32, silent = 0;
        var events = new ArrayList<SoundEvent>(); BuiltInRegistries.SOUND_EVENT.forEach(events::add);
        q.writeShort(events.size()); q.writeShort(tries); o.writeShort(events.size()); o.writeShort(tries);
        for (SoundEvent e : events) {
            String name = e.getLocation().getPath();
            q.writeUTF(name); o.writeUTF(name);
            for (int i = 0; i < tries; i++) {
                // Seeds as a server sends them, small and large.
                long seed = i < 8 ? i : new Random(name.hashCode() * 31L + i).nextLong();
                float[] c = cues[i % cues.length];
                q.writeInt((int) (seed >>> 32)); q.writeInt((int) seed); q.writeFloat(c[0]); q.writeFloat(c[1]);
                org.lwjgl.openal.AL10.TOLD.clear(); pool = null;
                var s = new net.minecraft.client.resources.sounds.SimpleSoundInstance(e, SoundSource.BLOCKS, c[0], c[1], net.minecraft.util.RandomSource.create(seed), 8.5, 65.5, 8.5);
                engine.play(s);
                o.writeFloat(c[0]); o.writeFloat(c[1]);
                o.writeBoolean(pool != null);
                if (pool == null) { silent++; continue; }
                var told = org.lwjgl.openal.AL10.TOLD;
                o.writeUTF(s.getSound().getLocation().getPath()); o.writeBoolean(pool == com.mojang.blaze3d.audio.Library.Pool.STREAMING);
                // AL_GAIN, AL_PITCH, AL_MAX_DISTANCE; it falls away in a straight line from the ear itself.
                o.writeFloat(told.get(0x100A)[0]); o.writeFloat(told.get(0x1003)[0]); o.writeFloat(told.get(0x1023)[0]);
                if (told.get(0x1021)[0] != 1 || told.get(0x1020)[0] != 0 || told.get(0xD000)[0] != 0xD003) throw new IllegalStateException(name + " falls away some other way");
            }
        }
        AskEntities.write(Path.of(args[0]).resolve("soundevents.asked.gz"), asked); AskEntities.write(Path.of(args[0]).resolve("soundevents.said.gz"), said);
        System.out.println("events " + events.size() + ", tries " + tries + " each, silent " + silent + ", raw " + said.size());
        System.exit(0);
    }
}
