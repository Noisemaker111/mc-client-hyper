import com.mojang.blaze3d.vertex.PoseStack;
import com.mojang.blaze3d.vertex.VertexConsumer;
import java.io.*;
import java.nio.file.*;
import java.util.*;
import java.util.zip.GZIPOutputStream;
import net.minecraft.client.renderer.ItemBlockRenderTypes;
import net.minecraft.client.renderer.RenderType;
import net.minecraft.client.renderer.block.BlockRenderDispatcher;
import net.minecraft.client.renderer.block.LiquidBlockRenderer;
import net.minecraft.client.renderer.block.model.BakedQuad;
import net.minecraft.client.renderer.texture.TextureAtlas;
import net.minecraft.client.renderer.texture.TextureAtlasSprite;
import net.minecraft.core.BlockPos;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.util.RandomSource;
import java.nio.file.Path;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.BlockStateProperties;

/** What the card holds of every picture blocks are drawn with, tick after tick, and of its four smaller copies: `SpriteContents.uploadFirstFrame`, `SpriteTicker.tickAndUpload` and `MipmapGenerator`. */
final class Moving {
    static final int FAR = 1, SHARP = 2;

    /** Which pictures the chunk builder draws from afar by their smaller copies, and which it never does (`RenderType.cutout`). */
    static Map<TextureAtlasSprite, Integer> used() {
        var used = new IdentityHashMap<TextureAtlasSprite, Integer>();
        var blocks = Vanilla.atlases.get(TextureAtlas.LOCATION_BLOCKS);
        for (BlockState s : Block.BLOCK_STATE_REGISTRY) {
            if (s.getRenderShape() == RenderShape.MODEL) {
                int how = ItemBlockRenderTypes.getChunkRenderType(s) == RenderType.cutout() ? SHARP : FAR;
                var model = Vanilla.shaper.getBlockModel(s);
                var sides = new ArrayList<net.minecraft.core.Direction>(List.of(net.minecraft.core.Direction.values())); sides.add(null);
                for (int seed = 0; seed < 16; seed++) for (var side : sides) for (BakedQuad q : model.getQuads(s, side, RandomSource.create(seed * 7919L))) used.merge(q.getSprite(), how, (a, b) -> a | b);
            }
        }
        for (String s : new String[] { "lava_still", "lava_flow", "water_still", "water_flow", "water_overlay" }) used.merge(blocks.get(net.minecraft.resources.ResourceLocation.withDefaultNamespace("block/" + s)), FAR, (a, b) -> a | b);
        return used;
    }

    public static void main(String[] args) throws Exception {
        Vanilla.start();
        com.mojang.blaze3d.systems.RenderSystem.initRenderThread();
        var used = used();
        var asks = new ByteArrayOutputStream(); var asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); var said = new DataOutputStream(says);
        var all = new TreeMap<String, TextureAtlasSprite>();
        for (var s : Vanilla.atlases.get(TextureAtlas.LOCATION_BLOCKS).values()) {
            var ticker = s.contents().createTicker();
            if (ticker != null || used.containsKey(s)) all.put(s.contents().name().getPath(), s);
        }
        asked.writeShort(all.size()); said.writeShort(all.size());
        int moments = 0;
        for (var e : all.entrySet()) {
            var c = e.getValue().contents();
            var ticker = c.createTicker();
            int wide = c.width(), high = c.height(), cycle = 0;
            if (ticker != null) for (Object f : (List<?>) Vanilla.get(Vanilla.get(c, net.minecraft.client.renderer.texture.SpriteContents.class, "animatedTexture"), Class.forName("net.minecraft.client.renderer.texture.SpriteContents$AnimatedTexture"), "frames"))
                cycle += Vanilla.UNSAFE.getInt(f, Vanilla.UNSAFE.objectFieldOffset(Vanilla.field(f.getClass(), "time")));
            // Every tick at first, then a few of each frame, until it has begun again.
            var ticks = new ArrayList<Integer>();
            for (int t = 0; t <= cycle + cycle / 3; t += t < 60 ? 1 : cycle < 700 ? 7 : 97) ticks.add(t);
            asked.writeUTF(e.getKey()); said.writeUTF(e.getKey());
            asked.writeByte(wide / 16); asked.writeByte(high / 16); said.writeByte(used.getOrDefault(e.getValue(), 0)); said.writeByte(ticker == null ? 0 : 1);
            asked.writeShort(ticks.size()); said.writeShort(ticks.size());
            org.lwjgl.opengl.GL11.cardWide = wide;
            byte[][] card = org.lwjgl.opengl.GL11.card = new byte[5][];
            for (int l = 0; l < 5; l++) card[l] = new byte[(wide >> l) * (high >> l) * 4];
            c.uploadFirstFrame(0, 0);
            int now = 0;
            for (int t : ticks) {
                for (; now < t; now++) ticker.tickAndUpload(0, 0);
                asked.writeShort(t); said.writeShort(t);
                for (byte[] level : card) sum(said, level);
                moments++;
            }
            org.lwjgl.opengl.GL11.card = null;
        }
        AskEntities.write(Path.of(args[0]).resolve("textures.asked.gz"), asks); AskEntities.write(Path.of(args[0]).resolve("textures.said.gz"), says);
        System.out.println("pictures " + all.size() + ", moments " + moments + ", raw " + says.size());
    }

    /** A picture as numbers: its fingerprint, which tells whether two are the same to the last bit, and its mean colour, which tells how far apart they are. */
    static void sum(DataOutputStream out, byte[] pixels) throws IOException {
        int print = 0x811c9dc5; long[] mean = new long[4];
        for (int i = 0; i < pixels.length; i++) { print = (print ^ pixels[i] & 255) * 16777619; mean[i & 3] += pixels[i] & 255; }
        out.writeInt(print);
        for (long m : mean) out.writeByte((int) (m * 4 / pixels.length)); // four numbers to a pixel
    }
}
