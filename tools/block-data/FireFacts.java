import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.BlockGetter;
import net.minecraft.world.level.block.BaseFireBlock;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.FireBlock;
import net.minecraft.world.level.block.entity.BlockEntity;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.material.FluidState;

public final class FireFacts {
    // With no ground, the EAST face is present exactly when the test block sustains fire.
    private record View(BlockState test) implements BlockGetter {
        static final BlockPos EAST = BlockPos.ZERO.east();
        public BlockEntity getBlockEntity(BlockPos pos) { return null; }
        public BlockState getBlockState(BlockPos pos) {
            return pos.equals(EAST) ? test : Blocks.AIR.defaultBlockState();
        }
        public FluidState getFluidState(BlockPos pos) { return getBlockState(pos).getFluidState(); }
        public int getHeight() { return 384; }
        public int getMinY() { return -64; }
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var data = new byte[(Block.BLOCK_STATE_REGISTRY.size() + 3) / 4];
        for (var state : Block.BLOCK_STATE_REGISTRY) {
            int id = Block.getId(state);
            var view = new View(state);
            int flags = state.isFaceSturdy(view, View.EAST, Direction.UP) ? 1 : 0;
            if (BaseFireBlock.getState(view, BlockPos.ZERO).getValue(FireBlock.EAST)) flags |= 2;
            data[id / 4] |= (byte) (flags << ((id % 4) * 2));
        }
        Files.write(Path.of(args[0]), data);
        Files.write(Path.of(args[1]), odds());
    }

    private static int odds(Object fire, String name, BlockState state) throws Exception {
        var method = FireBlock.class.getDeclaredMethod(name, BlockState.class);
        method.setAccessible(true);
        return (int) method.invoke(fire, state);
    }

    // The number of kinds, then how easily each catches fire, burns away and
    // is lit by lava, then the kind of every state.
    private static byte[] odds() throws Exception {
        var kinds = new java.util.LinkedHashMap<java.util.List<Integer>, Integer>();
        var states = new java.io.ByteArrayOutputStream();
        for (var state : Block.BLOCK_STATE_REGISTRY) {
            if (Block.getId(state) != states.size()) throw new IllegalStateException("Sparse state IDs");
            var kind = java.util.List.of(odds(Blocks.FIRE, "getIgniteOdds", state),
                odds(Blocks.FIRE, "getBurnOdds", state), state.ignitedByLava() ? 1 : 0);
            states.write(kinds.computeIfAbsent(kind, key -> kinds.size()));
        }
        var result = new java.io.ByteArrayOutputStream();
        result.write(kinds.size());
        for (var kind : kinds.keySet()) for (int value : kind) result.write(value);
        states.writeTo(result);
        return result.toByteArray();
    }
}
