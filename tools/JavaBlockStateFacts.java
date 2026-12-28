import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import net.minecraft.SharedConstants;
import net.minecraft.client.renderer.ItemBlockRenderTypes;
import net.minecraft.client.renderer.RenderType;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.util.Mth;
import net.minecraft.world.level.EmptyBlockGetter;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.Property;
import net.minecraft.world.phys.AABB;
import net.minecraft.world.phys.Vec3;

/**
 * Writes blood-client/client/block_state_facts.blood from vanilla 1.21.1's own code: each block state's light, how it shades
 * the cells around it, what each of its six sides hides of a neighbour, and the properties its state ids count through. Run it with the named jar and its libraries (truth-pack/numbers/setup.sh
 * puts both in ~/.mmt/game/1.21.1):
 *
 *   java -cp "$game/client-named.jar:$game/libs/*" tools/JavaBlockStateFacts.java blood-client/client/block_state_facts.blood
 */
public class JavaBlockStateFacts {
    // The client's face order: up, down, east, west, south, north.
    static final Direction[] FACES = {Direction.UP, Direction.DOWN, Direction.EAST, Direction.WEST, Direction.SOUTH, Direction.NORTH};
    static final LinkedHashMap<String, Integer> shapes = new LinkedHashMap<>();

    /** The face's shape as 16 rows of 16 sixteenths, each row four hex digits. */
    static int shape(BlockState state, Direction face) {
        int[] rows = new int[16];
        for (AABB box : state.getFaceOcclusionShape(EmptyBlockGetter.INSTANCE, BlockPos.ZERO, face).toAabbs()) {
            boolean flat = face.getAxis() == Direction.Axis.Y, side = face.getAxis() == Direction.Axis.X;
            double u0 = side ? box.minZ : box.minX, u1 = side ? box.maxZ : box.maxX;
            double v0 = flat ? box.minZ : box.minY, v1 = flat ? box.maxZ : box.maxY;
            for (int v = 0; v < 16; v++)
                for (int u = 0; u < 16; u++)
                    if ((u + 0.5) / 16 > u0 && (u + 0.5) / 16 < u1 && (v + 0.5) / 16 > v0 && (v + 0.5) / 16 < v1) rows[v] |= 1 << u;
        }
        StringBuilder hex = new StringBuilder();
        for (int row : rows) hex.append(String.format("%04x", row));
        return shapes.computeIfAbsent(hex.toString(), k -> shapes.size());
    }

    /** `count value` for each run of equal values, in state order. */
    static String runs(List<Integer> values) {
        StringBuilder out = new StringBuilder();
        for (int i = 0, j; i < values.size(); i = j) {
            for (j = i; j < values.size() && values.get(j).equals(values.get(i)); j++) {}
            out.append(j - i).append(' ').append(values.get(i)).append(' ');
        }
        return out.toString().trim();
    }

    static <T extends Comparable<T>> List<String> names(Property<T> property) {
        return property.getPossibleValues().stream().map(property::getName).toList();
    }

    static <T extends Comparable<T>> String name(BlockState state, Property<T> property) {
        return property.getName(state.getValue(property));
    }

    /**
     * How the state is moved off its cell (0 not at all, 1 sideways, 2 sideways and down, 3 sideways by half, 4 sideways and
     * half as far down), plus 8 where its random seed is that of the block below (the upper half of a tall plant or door).
     */
    static int placement(BlockState state) {
        double side = 0, down = 0;
        for (int x = 0; x < 64; x++)
            for (int z = 0; z < 64; z++) {
                Vec3 moved = state.getOffset(EmptyBlockGetter.INSTANCE, new BlockPos(x, 0, z));
                side = Math.max(side, Math.abs(moved.x));
                down = Math.max(down, -moved.y);
            }
        int moved = side == 0 ? 0 : down > 0.15 ? 2 : down > 0 ? 4 : side < 0.2 ? 3 : 1;
        BlockPos at = new BlockPos(5, 7, 9);
        return moved + (state.getSeed(at) == Mth.getSeed(at.below()) ? 8 : 0);
    }

    /**
     * What the state does to the light around it: 1 stands in the way of a diagonal cell, 2 lets no light through its cell,
     * 4 collides as a whole block, 8 darkens the corners it touches. Then 16 times its layer: 0 solid, 1 cutout, 2 translucent.
     */
    static int shading(BlockState state) {
        EmptyBlockGetter none = EmptyBlockGetter.INSTANCE;
        float brightness = state.getShadeBrightness(none, BlockPos.ZERO);
        if (brightness != 1f && brightness != 0.2f) throw new IllegalStateException(state + " shades by " + brightness);
        return (state.isViewBlocking(none, BlockPos.ZERO) && state.getLightBlock(none, BlockPos.ZERO) != 0 ? 1 : 0)
            + (state.isSolidRender(none, BlockPos.ZERO) ? 2 : 0)
            + (state.isCollisionShapeFullBlock(none, BlockPos.ZERO) ? 4 : 0)
            + (brightness == 1f ? 0 : 8) + 16 * layer(state);
    }

    /** The layer the block's model is drawn in, with fancy leaves. */
    static int layer(BlockState state) {
        ItemBlockRenderTypes.setFancy(true);
        RenderType type = ItemBlockRenderTypes.getChunkRenderType(state);
        if (type == RenderType.solid()) return 0;
        if (type == RenderType.cutout() || type == RenderType.cutoutMipped()) return 1;
        if (type == RenderType.translucent() || type == RenderType.tripwire()) return 2;
        throw new IllegalStateException(state + " is drawn in " + type);
    }

    /**
     * For a block that leaves out faces against its own kind: its number from 1 on, times 64, plus a bit a side (up, down,
     * east, west, south, north) that joins. Two of its states hide the face between them when both sides join.
     */
    static List<Integer> joins() {
        List<Integer> out = new ArrayList<>();
        int number = 0;
        for (Block block : BuiltInRegistries.BLOCK) {
            var states = block.getStateDefinition().getPossibleStates();
            int[] sides = new int[states.size()];
            boolean any = false;
            for (int i = 0; i < sides.length; i++)
                for (int f = 0; f < 6; f++)
                    for (BlockState other : states) if (states.get(i).skipRendering(other, FACES[f])) { sides[i] |= 1 << f; any = true; break; }
            if (block instanceof net.minecraft.world.level.block.LiquidBlock) any = false; // its own renderer's business
            if (any) {
                number++;
                for (int i = 0; i < sides.length; i++) for (int k = 0; k < sides.length; k++) for (int f = 0; f < 6; f++)
                    if (states.get(i).skipRendering(states.get(k), FACES[f]) != ((sides[i] >> f & 1) == 1 && (sides[k] >> (f ^ 1) & 1) == 1))
                        throw new IllegalStateException(block + " leaves out faces by another rule");
            }
            for (int side : sides) out.add(any ? number * 64 + side : 0);
        }
        return out;
    }

    public static void main(String[] args) throws IOException {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        shapes.put("0000".repeat(16), 0);
        LinkedHashMap<String, Integer> profiles = new LinkedHashMap<>();
        List<Integer> emission = new ArrayList<>(), profile = new ArrayList<>(), placement = new ArrayList<>(), shading = new ArrayList<>();
        for (BlockState state : Block.BLOCK_STATE_REGISTRY) {
            boolean fullBright = state.emissiveRendering(EmptyBlockGetter.INSTANCE, BlockPos.ZERO);
            emission.add(state.getLightEmission() + (fullBright ? 16 : 0));
            placement.add(placement(state));
            shading.add(shading(state));
            StringBuilder p = new StringBuilder(state.canOcclude() ? "1" : "0");
            for (Direction face : FACES) p.append(' ').append(shape(state, face));
            profile.add(profiles.computeIfAbsent(p.toString(), k -> profiles.size()));
        }
        StringBuilder blocks = new StringBuilder();
        for (Block block : BuiltInRegistries.BLOCK) {
            var states = block.getStateDefinition().getPossibleStates();
            var properties = block.getStateDefinition().getProperties();
            int first = Block.getId(states.get(0));
            blocks.append(blocks.isEmpty() ? "" : "|").append(BuiltInRegistries.BLOCK.getKey(block).getPath()).append(' ').append(first);
            int step = states.size();
            for (Property<?> property : properties) {
                List<String> values = names(property);
                step /= values.size();
                blocks.append(' ').append(property.getName()).append('=').append(String.join(",", values));
                // Ids must count through the values with the last property fastest, which is how the client reads them.
                for (int i = 0; i < states.size(); i++)
                    if (!name(states.get(i), property).equals(values.get(i / step % values.size())) || Block.getId(states.get(i)) != first + i)
                        throw new IllegalStateException(block + " does not number its states by " + property.getName());
            }
        }
        String text = """
            // Each block state's light, face occlusion shapes and properties, as vanilla 1.21.1's `BlockState` answers.
            // Written by `tools/JavaBlockStateFacts.java`; regenerate rather than edit.
            // @derived net/minecraft/world/level/block/state/BlockBehaviour$BlockStateBase.getLightEmission & getFaceOcclusionShape & canOcclude & getShadeBrightness & isViewBlocking & isSolidRender & isCollisionShapeFullBlock & skipRendering & net/minecraft/client/renderer/ItemBlockRenderTypes.getChunkRenderType

            namespace voxel_client

            /// `count light` runs over the states in order: the level emitted, plus 16 where the block draws itself fully lit.
            pub const STATE_EMISSION_RUNS: str = "%s"

            /// `count profile` runs over the states in order.
            pub const STATE_PROFILE_RUNS: str = "%s"

            /// `count placement` runs over the states in order: the offset kind, plus 8 where seeded from the block below.
            pub const STATE_PLACEMENT_RUNS: str = "%s"

            /// `count shading` runs over the states in order: 1 hides a diagonal cell, 2 solid to light, 4 a whole block to walk
            /// on, 8 darkens the corners it touches, and 16 times the layer its model is drawn in: solid, cutout, translucent.
            pub const STATE_SHADING_RUNS: str = "%s"

            /// `count join` runs over the states in order: 0, or for a block that leaves out faces against its own kind its number
            /// times 64 plus a bit for each side (up, down, east, west, south, north) that joins.
            pub const STATE_JOIN_RUNS: str = "%s"

            /// Seven numbers a profile: `canOcclude`, then the shape of its up, down, east, west, south and north face.
            pub const FACE_PROFILES: str = "%s"

            /// Sixteen rows of sixteen sixteenths a shape, four hex digits a row. Shape 0 is empty.
            pub const FACE_SHAPES: str = "%s"

            /// One block a `|`: its name, its first state id, then `property=value,value` in the order the ids count.
            pub const BLOCK_STATE_PROPERTIES: str = "%s"
            """.formatted(runs(emission), runs(profile), runs(placement), runs(shading), runs(joins()), String.join(" ", profiles.keySet()), String.join("", shapes.keySet()), blocks);
        Files.writeString(Path.of(args[0]), text);
        System.out.println(emission.size() + " states, " + profiles.size() + " profiles, " + shapes.size() + " shapes, " + text.length() + " bytes");
    }
}
