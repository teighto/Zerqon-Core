import java.io.*;
import java.nio.charset.StandardCharsets;
import java.nio.file.*;
import java.util.*;
import java.util.zip.GZIPOutputStream;
import net.minecraft.core.*;
import net.minecraft.core.registries.BuiltInRegistries;
import net.minecraft.server.MinecraftServer;
import net.minecraft.server.level.*;
import net.minecraft.world.InteractionHand;
import net.minecraft.world.item.*;
import net.minecraft.world.item.context.UseOnContext;
import net.minecraft.world.level.block.*;
import net.minecraft.world.level.block.state.BlockState;
import net.minecraft.world.phys.*;

/** Places every block item of a real vanilla server on many supports and records the outcome. */
public final class PlacementFacts {
    static final BlockPos AT = new BlockPos(8, 100, 8);
    static final String[] SUPPORTS = {"stone", "grass_block", "dirt", "farmland", "sand", "soul_sand", "oak_log", "jungle_log", "oak_leaves", "glass", "oak_fence", "cobblestone_wall", "stone_slab", "oak_stairs", "iron_chain", "clay", "mud", "obsidian", "end_stone", "crimson_nylium", "magma_block", "hopper", "oak_trapdoor", "dirt_path", "short_grass", "snow", "ice", "honey_block", "moss_block", "podzol", "mycelium", "water", "cactus", "sugar_cane", "bamboo", "end_rod", "oak_sign", "oak_hanging_sign", "chorus_plant", "big_dripleaf", "netherrack", "gravel", "piston", "chest", "lantern", "scaffolding", "kelp", "pointed_dripstone", "sulfur_block", "redstone_block"};
    static ServerLevel level; static ServerPlayer player; static PrintStream out;
    static final Map<BlockPos, BlockState> base = new HashMap<>();

    static BlockState state(String name) { return BuiltInRegistries.BLOCK.getValue(net.minecraft.resources.Identifier.parse(name)).defaultBlockState(); }
    static void raw(BlockPos at, BlockState state) { level.setBlock(at, state, Block.UPDATE_CLIENTS | Block.UPDATE_SKIP_ALL_SIDEEFFECTS); }
    static void put(BlockPos at, BlockState state) { raw(at, state); base.put(at, state); }
    static void reset(boolean forget) {
        for (BlockPos at : BlockPos.betweenClosed(AT.offset(-3, -3, -3), AT.offset(3, 3, 3))) {
            BlockState wanted = forget ? Blocks.AIR.defaultBlockState() : base.getOrDefault(at, Blocks.AIR.defaultBlockState());
            if (level.getBlockState(at) != wanted) raw(at.immutable(), wanted);
        }
        if (forget) base.clear();
        for (var entity : level.getEntities((net.minecraft.world.entity.Entity) null, new AABB(AT).inflate(12))) {
            if (SEEN.add(entity.getType().toString())) System.err.println("ENTITY " + entity.getType() + " after " + last);
            entity.discard();
        }
    }
    static final Set<String> SEEN = new HashSet<>();
    static String last = "";
    static String changes() {
        StringBuilder text = new StringBuilder();
        for (BlockPos at : BlockPos.betweenClosed(AT.offset(-2, -2, -2), AT.offset(2, 2, 2))) {
            BlockState now = level.getBlockState(at);
            if (now != base.getOrDefault(at, Blocks.AIR.defaultBlockState()))
                text.append(' ').append(at.getX() - 8).append(',').append(at.getY() - 100).append(',').append(at.getZ() - 8).append('=').append(Block.getId(now));
        }
        return text.toString();
    }
    static void use(Item item, BlockPos clicked, Direction face, float yaw, float pitch, Vec3 hit) {
        player.setYRot(yaw); player.setYHeadRot(yaw); player.setXRot(pitch); player.setOldRot();
        last = item.toString();
        ItemStack stack = new ItemStack(item);
        player.setItemInHand(InteractionHand.MAIN_HAND, stack);
        try { stack.useOn(new UseOnContext(player, InteractionHand.MAIN_HAND, new BlockHitResult(hit.add(clicked.getX(), clicked.getY(), clicked.getZ()), face, clicked, false))); }
        catch (RuntimeException | LinkageError unconnected) { /* The editor of a sign cannot open for a player without a client. */ }
    }
    static Vec3 hit(Direction face, double a, double b) {
        double c = face.getAxisDirection() == Direction.AxisDirection.POSITIVE ? 1 : 0;
        return switch (face.getAxis()) { case X -> new Vec3(c, a, b); case Y -> new Vec3(a, c, b); case Z -> new Vec3(b, a, c); };
    }
    static void record(String kind, Item item, Direction face, float yaw, float pitch, Vec3 hit) {
        use(item, AT, face, yaw, pitch, hit);
        out.println(kind + ' ' + BuiltInRegistries.ITEM.getKey(item).getPath() + ' ' + Block.getId(base.get(AT)) + ' ' + face.ordinal() + ' ' + yaw + ' ' + pitch + ' ' + hit.x + ',' + hit.y + ',' + hit.z + changes());
        reset(false);
    }
    static void run() throws Exception {
        level.getChunk(0, 0);
        player = new ServerPlayer(level.getServer(), level, new com.mojang.authlib.GameProfile(UUID.randomUUID(), "Probe"), ClientInformation.createDefault());
        player.setPos(8.5, 100, 11.9);
        List<Item> items = BuiltInRegistries.ITEM.stream().filter(item -> item instanceof BlockItem || item instanceof SolidBucketItem).toList();
        reset(true);
        for (String name : SUPPORTS) {
            put(AT, state(name));
            for (Item item : items) for (Direction face : Direction.values()) record("support", item, face, 30, 10, hit(face, .7, .3));
            reset(true);
        }
        put(AT, state("stone"));
        for (Item item : items) for (Direction face : Direction.values()) for (float yaw : new float[] {-170, -100, -60, -20, 30, 75, 130, 170}) for (float pitch : new float[] {-70, 5, 70})
            record("look", item, face, yaw, pitch, hit(face, .3, .6));
        reset(true);
        for (Direction face : Direction.values()) {
            put(AT, state("stone")); put(AT.relative(face), state("water"));
            for (Item item : items) record("water", item, face, 30, 10, hit(face, .7, .3));
            reset(true);
        }
        // The same block again: on itself, and next to itself in every direction.
        for (Item item : items) {
            for (int dx = -2; dx <= 2; dx++) for (int dz = -2; dz <= 2; dz++) put(AT.offset(dx, 0, dz), state("stone"));
            for (float yaw : new float[] {0, 90}) for (Direction side : new Direction[] {Direction.EAST, Direction.SOUTH, Direction.WEST, Direction.NORTH}) {
                use(item, AT, Direction.UP, 0, 10, new Vec3(.5, 1, .5));
                use(item, AT.relative(side), Direction.UP, yaw, 10, new Vec3(.5, 1, .5));
                out.println("pair " + BuiltInRegistries.ITEM.getKey(item).getPath() + ' ' + side.ordinal() + ' ' + yaw + changes());
                reset(false);
            }
            for (Direction face : Direction.values()) {
                use(item, AT, Direction.UP, 0, 10, new Vec3(.5, 1, .5));
                use(item, AT.above(), face, 30, 10, hit(face, .7, .3));
                out.println("again " + BuiltInRegistries.ITEM.getKey(item).getPath() + ' ' + face.ordinal() + changes());
                reset(false);
            }
            // What stays when the floor, or the wall behind it, is taken away.
            for (Direction face : Direction.values()) {
                use(item, AT, face, 30, 10, hit(face, .7, .3));
                level.setBlock(AT, Blocks.AIR.defaultBlockState(), Block.UPDATE_ALL);
                out.println("fall " + BuiltInRegistries.ITEM.getKey(item).getPath() + ' ' + face.ordinal() + changes());
                reset(false);
            }
            reset(true);
        }
    }
    public static void main(String[] args) throws Exception {
        out = new PrintStream(new GZIPOutputStream(new FileOutputStream(args[0])), false, StandardCharsets.UTF_8);
        net.minecraft.server.Main.main(new String[] {"--nogui"});
        MinecraftServer server = null;
        while (server == null) { Thread.sleep(200); server = find(); }
        while (!server.isReady()) Thread.sleep(200);
        MinecraftServer ready = server;
        level = ready.overworld();
        long start = System.currentTimeMillis();
        ready.submit(() -> { try { run(); } catch (Throwable error) { error.printStackTrace(); } }).join();
        out.close();
        System.err.println("FACTS DONE " + (System.currentTimeMillis() - start) + " ms");
        Runtime.getRuntime().halt(0);
    }
    static MinecraftServer find() throws Exception {
        for (Thread thread : Thread.getAllStackTraces().keySet()) if (thread.getName().equals("Server thread")) {
            Object task = field(field(thread, Thread.class, "holder"), null, "task");
            for (var field : task.getClass().getDeclaredFields()) {
                field.setAccessible(true);
                if (field.get(task) instanceof java.util.concurrent.atomic.AtomicReference<?> reference && reference.get() instanceof MinecraftServer server) return server;
            }
        }
        return null;
    }
    static Object field(Object owner, Class<?> type, String name) throws Exception { var field = (type == null ? owner.getClass() : type).getDeclaredField(name); field.setAccessible(true); return field.get(owner); }
}
