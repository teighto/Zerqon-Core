import java.nio.file.Files;
import java.nio.file.Path;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.EmptyBlockGetter;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.Blocks;
import net.minecraft.world.level.block.piston.PistonBaseBlock;

/// What a piston does to every block state, two bits each:
/// 0 moves it, 1 only pushes it, 2 breaks it and 3 cannot move it.
public final class PushFacts {
    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        var data = new byte[(Block.BLOCK_STATE_REGISTRY.size() + 3) / 4];
        for (var state : Block.BLOCK_STATE_REGISTRY) {
            int id = Block.getId(state);
            int fact;
            // The same order as in PistonBaseBlock.isPushable.
            if (state.is(Blocks.PISTON) || state.is(Blocks.STICKY_PISTON)) {
                fact = state.getValue(PistonBaseBlock.EXTENDED) ? 3 : 0;
            } else if (state.getDestroySpeed(EmptyBlockGetter.INSTANCE, BlockPos.ZERO) == -1.0F) {
                fact = 3;
            } else {
                fact = switch (state.getPistonPushReaction()) {
                    case IMMOVEABLE -> 3;
                    case POPPED -> 2;
                    case PUSH -> 1;
                    default -> state.hasBlockEntity() ? 3 : 0;
                };
            }
            data[id / 4] |= (byte) (fact << ((id % 4) * 2));
        }
        Files.write(Path.of(args[0]), data);
    }
}
