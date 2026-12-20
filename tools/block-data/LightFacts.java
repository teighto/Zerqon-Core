import java.io.ByteArrayOutputStream;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.Collections;
import java.util.List;
import net.minecraft.SharedConstants;
import net.minecraft.core.Direction;
import net.minecraft.server.Bootstrap;
import net.minecraft.world.level.block.Block;
import net.minecraft.world.phys.shapes.Shapes;
import net.minecraft.world.phys.shapes.VoxelShape;

public final class LightFacts {
    // Keep opposite directions next to each other, in the order used by lighting.rs.
    private static final List<Direction> DIRECTIONS = List.of(
        Direction.WEST, Direction.EAST, Direction.NORTH, Direction.SOUTH, Direction.DOWN, Direction.UP);

    private static int faceIndex(List<VoxelShape> faces, VoxelShape face) {
        for (int i = 0; i < faces.size(); i++) {
            if (Shapes.equal(faces.get(i), face)) return i;
        }
        faces.add(face);
        return faces.size() - 1;
    }

    public static void main(String[] args) throws Exception {
        SharedConstants.tryDetectVersion();
        Bootstrap.bootStrap();
        int count = Block.BLOCK_STATE_REGISTRY.size();
        byte[] light = new byte[count];
        byte[] classes = new byte[count];
        List<VoxelShape> faces = new ArrayList<>();
        faces.add(Shapes.empty());
        List<List<Integer>> profiles = new ArrayList<>();
        profiles.add(Collections.nCopies(6, 0));
        for (var state : Block.BLOCK_STATE_REGISTRY) {
            int id = Block.BLOCK_STATE_REGISTRY.getId(state);
            light[id] = (byte) ((state.getLightEmission() << 4) | Math.min(15, state.getLightDampening()));
            if (!state.canOcclude() || !state.useShapeForLightOcclusion()) continue;
            List<Integer> profile = new ArrayList<>(6);
            for (var direction : DIRECTIONS) {
                profile.add(faceIndex(faces, state.getFaceOcclusionShape(direction)));
            }
            int index = profiles.indexOf(profile);
            if (index < 0) {
                index = profiles.size();
                profiles.add(profile);
            }
            classes[id] = (byte) index;
        }
        if (profiles.size() > 255) throw new IllegalStateException("Light profile limit exceeded");
        // Store only whether each pair of neighboring faces blocks propagation.
        var result = new ByteArrayOutputStream();
        result.write(profiles.size());
        result.writeBytes(classes);
        for (var source : profiles) {
            for (var destination : profiles) {
                int blocked = 0;
                for (int i = 0; i < DIRECTIONS.size(); i++) {
                    if (Shapes.faceShapeOccludes(faces.get(source.get(i)), faces.get(destination.get(i ^ 1)))) {
                        blocked |= 1 << i;
                    }
                }
                result.write(blocked);
            }
        }
        Files.write(Path.of(args[0]), light);
        Files.write(Path.of(args[1]), result.toByteArray());
    }
}
