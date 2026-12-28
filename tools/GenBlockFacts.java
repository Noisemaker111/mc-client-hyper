import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import net.minecraft.SharedConstants;
import net.minecraft.core.*;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.EmptyBlockGetter;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.Property;
import net.minecraft.world.level.material.FluidState;
import net.minecraft.world.phys.AABB;

/**
 * Writes `blood-client/client/block_facts_table.blood`: what vanilla 1.21.1 itself says of every block state that the
 * client cannot read from the jar's assets (its properties, shapes, flags and fluid).
 *
 * <pre>
 * bash truth-pack/numbers/setup.sh   # once: ~/.mmt/game/1.21.1
 * g=~/.mmt/game/1.21.1; javac -d /var/tmp/facts -cp "$g/client-named.jar:$g/libs/*" tools/GenBlockFacts.java
 * java -cp "/var/tmp/facts:$g/client-named.jar:$g/libs/*" GenBlockFacts blood-client/client/block_facts_table.blood
 * </pre>
 */
public final class GenBlockFacts {
    static final Map<String, Integer> shapes = new LinkedHashMap<>();

    static int shape(List<AABB> boxes) {
        StringBuilder s = new StringBuilder();
        for (AABB b : boxes)
            for (double v : new double[] {b.minX, b.minY, b.minZ, b.maxX, b.maxY, b.maxZ}) s.append(Math.round(v * 256)).append(',');
        return shapes.computeIfAbsent(s.toString(), k -> shapes.size());
    }

    public static void main(String[] args) throws IOException {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var at = BlockPos.ZERO;
        var none = EmptyBlockGetter.INSTANCE;
        StringBuilder blocks = new StringBuilder();
        for (Block b : BuiltInRegistries.BLOCK) {
            var states = b.getStateDefinition().getPossibleStates();
            int base = Block.getId(states.get(0));
            blocks.append(BuiltInRegistries.BLOCK.getKey(b).getPath()).append(' ').append(base).append(' ').append(states.size());
            // `FallingDustParticle.Provider`: a falling block's own dust colour, else what `BlockColors.getColor` falls back to.
            int dust = b.defaultBlockState().getMapColor(none, at).col;
            if (b instanceof FallingBlock f) dust = f.getDustColor(b.defaultBlockState(), none, at) & 0xFFFFFF;
            int ignite = 0;
            var odds = FireBlock.class.getDeclaredFields();
            for (var field : odds)
                if (field.getName().equals("igniteOdds")) {
                    try { field.setAccessible(true); ignite = ((it.unimi.dsi.fastutil.objects.Object2IntMap<Block>) field.get(Blocks.FIRE)).getInt(b); }
                    catch (IllegalAccessException e) { throw new IllegalStateException(e); }
                }
            blocks.append(' ').append(dust).append(' ').append(ignite > 0 ? 1 : 0);
            for (Property<?> p : b.getStateDefinition().getProperties()) {
                blocks.append(' ').append(p.getName()).append('=');
                StringJoiner values = new StringJoiner("|");
                for (Object v : p.getPossibleValues()) values.add(name(p, (Comparable) v));
                blocks.append(values);
            }
            blocks.append('\n');
        }
        StringBuilder runs = new StringBuilder();
        String last = null;
        int count = 0;
        for (BlockState s : Block.BLOCK_STATE_REGISTRY) {
            int flags = 0;
            if (s.isAir()) flags |= 1;
            if (s.canOcclude()) flags |= 2;
            if (s.isSolidRender(none, at)) flags |= 4;
            if (s.isCollisionShapeFullBlock(none, at)) flags |= 8;
            for (Direction d : Direction.values()) if (s.isFaceSturdy(none, at, d)) flags |= 16 << d.ordinal();
            if (s.liquid() || s.canBeReplaced()) flags |= 1 << 10;
            if (s.getRenderShape() == RenderShape.INVISIBLE) flags |= 1 << 11;
            if (s.shouldSpawnTerrainParticles()) flags |= 1 << 12;
            FluidState f = s.getFluidState();
            int fluid = 0;
            if (!f.isEmpty()) {
                boolean water = f.getType() == net.minecraft.world.level.material.Fluids.WATER || f.getType() == net.minecraft.world.level.material.Fluids.FLOWING_WATER;
                boolean falling = f.hasProperty(net.minecraft.world.level.material.FlowingFluid.FALLING) && f.getValue(net.minecraft.world.level.material.FlowingFluid.FALLING);
                fluid = (water ? 1 : 2) | (f.isSource() ? 4 : 0) | (falling ? 8 : 0) | f.getAmount() << 4;
            }
            String here = shape(s.getCollisionShape(none, at).toAabbs()) + "," + shape(s.getShape(none, at).toAabbs()) + "," + flags + "," + fluid;
            if (here.equals(last)) count++;
            else {
                if (last != null) runs.append(count).append(',').append(last).append('\n');
                last = here;
                count = 1;
            }
        }
        runs.append(count).append(',').append(last).append('\n');
        StringBuilder boxes = new StringBuilder();
        for (String s : shapes.keySet()) boxes.append(s).append('\n');

        StringBuilder types = new StringBuilder();
        for (var t : BuiltInRegistries.PARTICLE_TYPE) types.append(BuiltInRegistries.PARTICLE_TYPE.getKey(t).getPath()).append(t.getOverrideLimiter() ? " far" : "").append('\n');
        String out = "/// Written by `tools/GenBlockFacts.java` from vanilla 1.21.1's own code; do not edit by hand.\n"
            + "namespace voxel_client\n\n"
            + "/// One block to a line, in registry order: name, first state, states, falling-dust colour where no tint applies,\n"
            + "/// whether fire takes to it, then each property with its values in the order state numbers count them.\n"
            + "/// @derived net/minecraft/world/level/block/Blocks\n"
            + "pub const BLOCK_FACTS_BLOCKS: str = \"\"\"\n" + blocks + "\"\"\"\n\n"
            + "/// Runs of states alike: how many, collision shape, outline shape, flags, fluid.\n"
            + "/// @derived net/minecraft/world/level/block/state/BlockBehaviour\n"
            + "pub const BLOCK_FACTS_STATES: str = \"\"\"\n" + runs + "\"\"\"\n\n"
            + "/// One shape to a line: its boxes' `x0,y0,z0,x1,y1,z1`, in 256ths of a block.\n"
            + "/// @derived net/minecraft/world/phys/shapes/VoxelShape\n"
            + "pub const BLOCK_FACTS_SHAPES: str = \"\"\"\n" + boxes + "\"\"\"\n\n"
            + "/// Particle types, one to a line, in the order the protocol numbers them; `far` ones show at any distance.\n"
            + "/// @derived net/minecraft/core/particles/ParticleTypes\n"
            + "pub const PARTICLE_TYPE_NAMES: str = \"\"\"\n" + types + "\"\"\"\n";
        Files.writeString(Path.of(args[0]), out, StandardCharsets.UTF_8);
    }

    @SuppressWarnings("unchecked")
    static <T extends Comparable<T>> String name(Property<T> p, Comparable<?> v) {
        return p.getName((T) v);
    }
}
