import java.io.DataOutputStream;
import java.io.IOException;
import java.util.*;
import net.minecraft.client.multiplayer.ClientLevel;
import net.minecraft.client.renderer.DimensionSpecialEffects;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.Holder;
import net.minecraft.core.registries.Registries;
import net.minecraft.world.level.BlockAndTintGetter;
import net.minecraft.world.level.ColorResolver;
import net.minecraft.world.level.LightLayer;
import net.minecraft.world.level.biome.Biome;
import net.minecraft.world.level.biome.BiomeManager;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.lighting.LevelLightEngine;
import net.minecraft.world.level.material.FluidState;

/** A box of chunk sections with given blocks, light and biomes, answered by vanilla's own level code for shade and tint. */
final class World implements BlockAndTintGetter {
    static final long BIOME_SEED = 7_426_513_377_003L;
    static List<Holder.Reference<Biome>> biomes;

    final String name;
    final int cx, sy, cz, nx, ny, nz; // first section, and how many each way
    final char[] states;
    final byte[] light; // sky << 4 | block
    final byte[] biome; // one per quart cell
    final List<BlockPos> asked = new ArrayList<>();
    boolean flat, fast; // smooth lighting off, leaves without holes
    int blend = 2; // how far biome colours run into each other
    World set(boolean flat, boolean fast, int blend) { this.flat = flat; this.fast = fast; this.blend = blend; return this; }
    /** Its video settings where they are not the usual ones. */
    String settings() { return (flat ? ", smooth lighting off" : "") + (fast ? ", fast leaves" : "") + (blend != 2 ? ", biome blend " + blend : ""); }
    final ClientLevel level = Vanilla.blank(ClientLevel.class);

    World(String name, int cx, int sy, int cz, int nx, int ny, int nz) {
        this.name = name; this.cx = cx; this.sy = sy; this.cz = cz; this.nx = nx; this.ny = ny; this.nz = nz;
        states = new char[nx * ny * nz * 4096];
        light = new byte[states.length];
        Arrays.fill(light, (byte) 0xF0);
        biome = new byte[nx * ny * nz * 64];
        Arrays.fill(biome, (byte) biomeId("plains"));
        Vanilla.set(level, ClientLevel.class, "effects", new DimensionSpecialEffects.OverworldEffects());
        Vanilla.set(level, net.minecraft.world.level.Level.class, "biomeManager", new BiomeManager(this::quart, BIOME_SEED));
    }

    static int biomeId(String name) {
        if (biomes == null) {
            biomes = new ArrayList<>(Vanilla.registries.lookupOrThrow(Registries.BIOME).listElements().toList());
            biomes.sort(Comparator.comparing(b -> b.key().location().toString()));
        }
        for (int i = 0; i < biomes.size(); i++) if (biomes.get(i).key().location().getPath().equals(name)) return i;
        throw new IllegalArgumentException(name);
    }

    private Holder<Biome> quart(int x, int y, int z) {
        x = Math.clamp(x - cx * 4, 0, nx * 4 - 1); y = Math.clamp(y - sy * 4, 0, ny * 4 - 1); z = Math.clamp(z - cz * 4, 0, nz * 4 - 1);
        return biomes.get(biome[(y * nz * 4 + z) * nx * 4 + x]);
    }

    int at(int x, int y, int z) {
        x -= cx * 16; y -= sy * 16; z -= cz * 16;
        return x < 0 || y < 0 || z < 0 || x >= nx * 16 || y >= ny * 16 || z >= nz * 16 ? -1 : (y * nz * 16 + z) * nx * 16 + x;
    }

    BlockPos local(int x, int y, int z) { return new BlockPos(cx * 16 + x, sy * 16 + y, cz * 16 + z); }
    void put(BlockPos p, BlockState s) { states[at(p.getX(), p.getY(), p.getZ())] = (char) Block.getId(s); }
    void light(BlockPos p, int sky, int block) { light[at(p.getX(), p.getY(), p.getZ())] = (byte) (sky << 4 | block); }
    void ask(BlockPos p) { asked.add(p); }

    /** Light as vanilla would let it stand: a block that stops light holds none, the rest vary smoothly with place. */
    void shadeLight(Random r) {
        double a = r.nextDouble() * 6, b = r.nextDouble() * 6, c = r.nextDouble() * 6;
        for (int y = 0; y < ny * 16; y++) for (int z = 0; z < nz * 16; z++) for (int x = 0; x < nx * 16; x++) {
            BlockPos p = local(x, y, z);
            boolean dark = getBlockState(p).isSolidRender(this, p);
            int sky = (int) Math.round(9 + 6 * Math.sin(a + x * 0.9 + y * 0.7) * Math.cos(b + z * 0.8));
            int block = (int) Math.round(6 + 7 * Math.sin(c + z * 0.6 - x * 0.5 + y * 0.8));
            light(p, dark ? 0 : Math.clamp(sky, 0, 15), dark ? 0 : Math.clamp(block, 0, 15));
        }
    }

    @Override public BlockState getBlockState(BlockPos p) { int i = at(p.getX(), p.getY(), p.getZ()); return i < 0 ? Blocks.AIR.defaultBlockState() : Block.stateById(states[i]); }
    @Override public FluidState getFluidState(BlockPos p) { return getBlockState(p).getFluidState(); }
    @Override public BlockEntity getBlockEntity(BlockPos p) { return null; }
    @Override public int getHeight() { return 384; }
    @Override public int getMinBuildHeight() { return -64; }
    @Override public float getShade(Direction d, boolean shaded) { return level.getShade(d, shaded); }
    @Override public LevelLightEngine getLightEngine() { throw new UnsupportedOperationException(); }
    @Override public int getBlockTint(BlockPos p, ColorResolver c) { return level.calculateBlockTint(p, c); }
    @Override public int getBrightness(LightLayer l, BlockPos p) {
        int i = at(p.getX(), p.getY(), p.getZ());
        return i < 0 ? (l == LightLayer.SKY ? 15 : 0) : l == LightLayer.SKY ? (light[i] >> 4) & 15 : light[i] & 15;
    }
    @Override public int getRawBrightness(BlockPos p, int darken) { return Math.max(getBrightness(LightLayer.BLOCK, p), getBrightness(LightLayer.SKY, p) - darken); }

    /** The question as the Blood side reads it: no answer is in it. */
    void write(DataOutputStream out) throws IOException {
        byte[] n = name.getBytes("US-ASCII");
        out.writeByte(n.length); out.write(n);
        out.writeInt(cx); out.writeInt(sy); out.writeInt(cz);
        out.writeByte(nx); out.writeByte(ny); out.writeByte(nz);
        out.writeLong(BIOME_SEED);
        out.writeByte((flat ? 1 : 0) | (fast ? 2 : 0)); out.writeByte(blend);
        for (char s : states) out.writeShort(s);
        out.write(light); out.write(biome);
    }
}
