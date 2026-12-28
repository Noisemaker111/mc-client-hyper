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

/** What `tools/dump-movement` told of vanilla's own player among blocks, parted in what was asked and what came of it. */
final class Moved {
    record Place(byte[] asked, long came, BitSet by) {}
    /** Of all the places asked, so many are kept for each rule: common ones are come by everywhere, and hay is seldom landed on. */
    static final int EACH = 200;

    public static void main(String[] args) throws Exception {
        part(args, "moved.bin", "movement"); part(args, "rode.bin", "riding");
        System.exit(0);
    }

    static void part(String[] args, String told, String family) throws Exception {
        boolean rides = family.equals("riding");
        var from = new DataInputStream(new BufferedInputStream(new FileInputStream(args[2] + "/" + told)));
        int places = from.readInt();
        if (from.readByte() != 0) throw new IllegalStateException("every tick is told, where one number for each place was asked for");
        int rules = from.readUnsignedShort();
        var names = new String[rules]; for (int i = 0; i < rules; i++) names[i] = from.readUTF();
        var all = new ArrayList<Place>();
        int[] seen = new int[rules];
        for (int n = 0; n < places; n++) {
            var bytes = new ByteArrayOutputStream(); var asked = new DataOutputStream(bytes);
            pass(from, asked, 9); int high = pass(from, asked, 1)[0]; pass(from, asked, 1 + high);
            pass(from, asked, 2 * pass(from, asked, 1)[0]); pass(from, asked, 12);
            int f;
            if (rides) {
                pass(from, asked, 1); f = java.nio.ByteBuffer.wrap(pass(from, asked, 2)).getShort();
                pass(from, asked, 6 * 8 + 6 * 8 + 4 + 4 + 2 + 4); // what the mount is good for, where it stands and goes, and what it is under
                pass(from, asked, 25 * pass(from, asked, 1)[0]); // the others about
            } else {
                f = java.nio.ByteBuffer.wrap(pass(from, asked, 4)).getInt();
                pass(from, asked, 4 + 12 * 8 + 4 + 6 * 8 + 4 + ((f & 32768) != 0 ? 32 : 0) + ((f & 65536) != 0 ? 8 : 0)); // the border, and the chunk that has not come
            }
            int ticks = java.nio.ByteBuffer.wrap(pass(from, asked, 2)).getShort();
            for (int t = 0; t < ticks; t++) {
                if ((pass(from, asked, 1)[0] & 128) != 0) pass(from, asked, 8);
                if (!rides) continue;
                int acts = pass(from, asked, 1)[0]; pass(from, asked, acts == 1 ? 24 : acts == 2 ? 32 : 0); // knocked, or put elsewhere by the server
                if ((f & 256) != 0 && t % 6 == 0) for (int is; (is = pass(from, asked, 1)[0]) != 0; ) if (is == 1) pass(from, asked, 16); // a block a piston moves
            }
            long came = from.readLong();
            var by = new BitSet();
            for (int k = from.readUnsignedShort(); k > 0; k--) by.set(from.readUnsignedShort());
            by.stream().forEach(r -> seen[r]++);
            all.add(new Place(bytes.toByteArray(), came, by));
        }
        if (from.read() >= 0) throw new IllegalStateException("more was told than places were asked");
        // The rarest rules choose first.
        var kept = new BitSet(); int[] has = new int[rules];
        for (int r : java.util.stream.IntStream.range(0, rules).boxed().sorted(Comparator.comparingInt(r -> seen[r])).mapToInt(r -> r).toArray())
            for (int n = 0; n < places && has[r] < EACH; n++) if (!kept.get(n) && all.get(n).by.get(r)) { kept.set(n); all.get(n).by.stream().forEach(k -> has[k]++); }

        var asks = new ByteArrayOutputStream(); var asked = new DataOutputStream(asks);
        var says = new ByteArrayOutputStream(); var said = new DataOutputStream(says);
        asked.writeInt(kept.cardinality());
        said.writeShort(rules); for (String name : names) said.writeUTF(name);
        said.writeInt(kept.cardinality());
        for (int n = kept.nextSetBit(0); n >= 0; n = kept.nextSetBit(n + 1)) {
            var place = all.get(n);
            asked.write(place.asked); said.writeLong(place.came); said.write(Arrays.copyOf(place.by.toByteArray(), (rules + 7) / 8));
        }
        AskEntities.write(Path.of(args[0], family + ".asked.gz"), asks); AskEntities.write(Path.of(args[0], family + ".said.gz"), says);
        System.out.println(family + ": " + kept.cardinality() + " of " + places + " places kept; come by least: " + java.util.stream.IntStream.range(0, rules).filter(r -> has[r] > 0 && has[r] < EACH).mapToObj(r -> names[r] + " " + has[r]).toList());
    }
    static byte[] pass(DataInputStream from, DataOutputStream to, int n) throws IOException { byte[] b = from.readNBytes(n); if (b.length != n) throw new EOFException(); to.write(b); return b; }
}
