import java.io.DataOutputStream;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.List;
import net.minecraft.SharedConstants;
import net.minecraft.core.BlockPos;
import net.minecraft.core.Direction;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.EmptyBlockGetter;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.level.block.SupportType;
import net.minecraft.world.level.block.state.BlockBehaviour;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.level.block.state.properties.NoteBlockInstrument;

/** What blocks can lean on, and which vanilla class decides how a block is placed. */
public final class SupportFacts {
    /** The class that declares a method, or "-" when the block keeps the common behavior. */
    private static String owner(Block block, String method) {
        for (Class<?> type = block.getClass(); type != null && type != BlockBehaviour.class && type != Block.class; type = type.getSuperclass())
            for (var declared : type.getDeclaredMethods())
                if (declared.getName().equals(method) && !declared.isBridge())
                    return type.getSimpleName().replaceAll("Block$", "");
        return "-";
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        try (var out = new DataOutputStream(Files.newOutputStream(Path.of(args[0])))) {
            for (var state : Block.BLOCK_STATE_REGISTRY) out.writeInt(Integer.reverseBytes(flags(state)));
        }
        List<String> lines = new ArrayList<>();
        for (var block : BuiltInRegistries.BLOCK)
            lines.add(BuiltInRegistries.BLOCK.getKey(block).getPath() + ' ' + owner(block, "getStateForPlacement") + ' ' + owner(block, "canSurvive") + ' ' + owner(block, "updateShape")
                    + ' ' + owner(block, "mayPlaceOn") + ' ' + block.defaultBlockState().instrument().getSerializedName() + ' ' + block.getExplosionResistance() + ' ' + sound(block));
        Files.writeString(Path.of(args[1]), String.join("\n", lines) + "\n", StandardCharsets.UTF_8);
    }

    /** What placing the block sounds like. */
    private static String sound(Block block) {
        var sounds = block.defaultBlockState().getSoundType();
        return sounds.getPlaceSound().location().getPath() + ' ' + sounds.getVolume() + ' ' + sounds.getPitch();
    }

    private static int flags(BlockState state) {
        var level = EmptyBlockGetter.INSTANCE;
        int flags = 0;
        // Shapes that ask a world for more cannot support anything here.
        try {
            for (Direction side : Direction.values()) {
                int bit = side.ordinal();
                if (state.isFaceSturdy(level, BlockPos.ZERO, side, SupportType.FULL)) flags |= 1 << bit;
                if (state.isFaceSturdy(level, BlockPos.ZERO, side, SupportType.CENTER)) flags |= 1 << (bit + 6);
                if (state.isFaceSturdy(level, BlockPos.ZERO, side, SupportType.RIGID)) flags |= 1 << (bit + 12);
                if (Block.isFaceFull(state.getCollisionShape(level, BlockPos.ZERO), side)) flags |= 1 << (bit + 18);
            }
            if (!state.getCollisionShape(level, BlockPos.ZERO).getFaceShape(Direction.UP).isEmpty()) flags |= 1 << 26;
            if (state.isCollisionShapeFullBlock(level, BlockPos.ZERO)) flags |= 1 << 27;
        } catch (RuntimeException asked) { flags = 0; }
        if (solid(state)) flags |= 1 << 24;
        if (state.isSolidRender()) flags |= 1 << 25;
        if (state.canBeReplaced()) flags |= 1 << 28;
        return flags;
    }

    @SuppressWarnings("deprecation")
    private static boolean solid(BlockState state) { return state.isSolid(); }
}
