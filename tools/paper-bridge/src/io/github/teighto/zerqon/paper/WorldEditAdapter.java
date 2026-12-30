package io.github.teighto.zerqon.paper;

import java.lang.classfile.ClassFile;
import java.lang.classfile.TypeKind;
import java.lang.constant.ClassDesc;
import java.lang.constant.ConstantDescs;
import java.lang.constant.MethodTypeDesc;
import java.lang.invoke.MethodType;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.lang.reflect.Proxy;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Locale;
import java.util.Map;
import java.util.Set;
import org.bukkit.Location;
import org.bukkit.Material;
import org.bukkit.NamespacedKey;
import org.bukkit.World;
import org.bukkit.block.Block;
import org.bukkit.block.data.BlockData;
import org.bukkit.inventory.ItemStack;

/**
 * WorldEdit asks each server version for an adapter and lets a server name its own. This is ours. It is
 * made while WorldEdit loads, because the interface it implements comes with the plugin.
 */
public final class WorldEditAdapter {
    static final String MAIN = "com.sk89q.worldedit.bukkit.WorldEditPlugin";
    static final String NAME = "com.sk89q.worldedit.bukkit.adapter.impl.zerqon.ZerqonAdapter";
    private static final String WORLDEDIT = "com.sk89q.worldedit.";
    private static final ClassDesc SELF = ClassDesc.of(WorldEditAdapter.class.getName());
    private WorldEditAdapter() {}

    /** A class whose abstract methods all call {@link #call}. */
    static byte[] generate(ClassLoader loader) throws ClassNotFoundException {
        Class<?> contract = Class.forName(WORLDEDIT + "bukkit.adapter.BukkitImplAdapter", false, loader);
        ClassDesc name = ClassDesc.of(NAME);
        return ClassFile.of().build(name, builder -> {
            builder.withFlags(ClassFile.ACC_PUBLIC | ClassFile.ACC_FINAL | ClassFile.ACC_SUPER);
            builder.withInterfaceSymbols(contract.describeConstable().orElseThrow());
            builder.withMethodBody(ConstantDescs.INIT_NAME, ConstantDescs.MTD_void, ClassFile.ACC_PUBLIC, code -> code.aload(0).invokespecial(ConstantDescs.CD_Object, ConstantDescs.INIT_NAME, ConstantDescs.MTD_void).return_());
            for (Method method : contract.getMethods()) {
                if (!Modifier.isAbstract(method.getModifiers())) continue;
                MethodTypeDesc type = MethodType.methodType(method.getReturnType(), method.getParameterTypes()).describeConstable().orElseThrow();
                builder.withMethodBody(method.getName(), type, ClassFile.ACC_PUBLIC, code -> {
                    // No parameter of this interface is primitive.
                    code.ldc(method.getName()).loadConstant(type.parameterCount()).anewarray(ConstantDescs.CD_Object);
                    for (int index = 0; index < type.parameterCount(); index++) code.dup().loadConstant(index).loadLocal(TypeKind.REFERENCE, code.parameterSlot(index)).aastore();
                    code.aload(0).invokestatic(SELF, "call", MethodTypeDesc.of(ConstantDescs.CD_Object, ConstantDescs.CD_String, ConstantDescs.CD_Object.arrayType(), ConstantDescs.CD_Object));
                    if (method.getReturnType() == void.class) code.pop().return_();
                    else if (method.getReturnType() == boolean.class) code.checkcast(ConstantDescs.CD_Boolean).invokevirtual(ConstantDescs.CD_Boolean, "booleanValue", MethodTypeDesc.of(ConstantDescs.CD_boolean)).ireturn();
                    else code.checkcast(type.returnType()).areturn();
                });
            }
        });
    }

    public static Object call(String name, Object[] arguments, Object adapter) {
        ClassLoader loader = adapter.getClass().getClassLoader();
        try {
            return switch (name) {
                case "getProperties" -> properties(loader, (String) arguments[0].getClass().getMethod("id").invoke(arguments[0]));
                case "getBlock" -> block(loader, (Location) arguments[0]);
                case "getFullBlock" -> { Object block = block(loader, (Location) arguments[0]); yield block.getClass().getMethod("toBaseBlock").invoke(block); }
                case "getRichBlockName" -> translated(loader, "block", arguments[0]);
                case "getRichItemName" -> translated(loader, "item", arguments[0].getClass().getSimpleName().equals("ItemType") ? arguments[0] : arguments[0].getClass().getMethod("getType").invoke(arguments[0]));
                case "adapt" -> arguments[0] instanceof ItemStack item ? stack(loader, item) : item(arguments[0]);
                case "getSupportedSideEffects" -> Set.of(constant(loader, "util.SideEffect", "NEIGHBORS"));
                case "canPlaceAt" -> true;
                case "createWorldNativeAccess" -> access(loader, (World) arguments[0]);
                case "getDataFixer", "getBlockMaterial", "getEntity", "createEntity", "sendFakeNBT", "sendFakeOP" -> null;
                default -> throw Stubs.unsupported("WorldEdit adapter method " + name);
            };
        } catch (InvocationTargetException failure) { throw new IllegalStateException("WorldEdit call failed in " + name, failure.getCause()); }
        catch (ReflectiveOperationException failure) { throw new IllegalStateException("This WorldEdit version is not supported: " + name, failure); }
    }

    /**
     * WorldEdit refuses to edit through the plain Bukkit API unless its own configuration allows that, so
     * it gets a direct way in. The writes still go through this server in one batch.
     */
    private static Object access(ClassLoader loader, World world) throws ReflectiveOperationException {
        Class<?> contract = type(loader, "internal.wna.WorldNativeAccess"), vector = type(loader, "math.BlockVector3");
        Method x = vector.getMethod("x"), y = vector.getMethod("y"), z = vector.getMethod("z");
        Method data = type(loader, "bukkit.BukkitAdapter").getMethod("adapt", type(loader, "world.block.BlockStateHolder"));
        Method any = type(loader, "util.SideEffectSet").getMethod("doesApplyAny");
        return Proxy.newProxyInstance(loader, new Class<?>[]{contract}, (proxy, method, arguments) -> switch (method.getName()) {
            case "setBlock" -> {
                Block block = world.getBlockAt((int) x.invoke(arguments[0]), (int) y.invoke(arguments[0]), (int) z.invoke(arguments[0]));
                BlockData next = (BlockData) data.invoke(null, arguments[1]);
                if (block.getBlockData().equals(next)) yield false;
                block.setBlockData(next, (boolean) any.invoke(arguments[2]));
                yield true;
            }
            // Neighbours were already told by the write itself.
            case "applySideEffects", "setCurrentSideEffectSet" -> null;
            case "hashCode" -> System.identityHashCode(proxy);
            case "equals" -> proxy == arguments[0];
            case "toString" -> "ZerqonWorldAccess(" + world.getName() + ")";
            default -> throw Stubs.unsupported("WorldEdit world method " + method.getName());
        });
    }

    private static Class<?> type(ClassLoader loader, String name) throws ClassNotFoundException { return Class.forName(WORLDEDIT + name, true, loader); }
    private static Object constant(ClassLoader loader, String type, String name) throws ReflectiveOperationException { return type(loader, type).getMethod("valueOf", String.class).invoke(null, name); }
    private static Object block(ClassLoader loader, Location at) throws ReflectiveOperationException {
        return type(loader, "bukkit.BukkitAdapter").getMethod("adapt", BlockData.class).invoke(null, at.getBlock().getBlockData());
    }
    private static Object translated(ClassLoader loader, String kind, Object named) throws ReflectiveOperationException {
        NamespacedKey key = NamespacedKey.fromString((String) named.getClass().getMethod("id").invoke(named));
        Material material = Material.matchMaterial(key.toString());
        String text = material != null ? material.translationKey() : kind + "." + key.getNamespace() + "." + key.getKey();
        return type(loader, "util.formatting.text.TranslatableComponent").getMethod("of", String.class).invoke(null, text);
    }
    private static Object stack(ClassLoader loader, ItemStack item) throws ReflectiveOperationException {
        Class<?> itemType = type(loader, "world.item.ItemType");
        Object found = type(loader, "world.item.ItemTypes").getMethod("get", String.class).invoke(null, item.getType().getKey().toString());
        return type(loader, "blocks.BaseItemStack").getConstructor(itemType, int.class).newInstance(found, item.getAmount());
    }
    private static ItemStack item(Object stack) throws ReflectiveOperationException {
        Object type = stack.getClass().getMethod("getType").invoke(stack);
        Material material = Material.matchMaterial((String) type.getClass().getMethod("id").invoke(type));
        return new ItemStack(material == null ? Material.AIR : material, (int) stack.getClass().getMethod("getAmount").invoke(stack));
    }

    private static Map<String, Object> properties(ClassLoader loader, String id) throws ReflectiveOperationException {
        Map<String, Object> result = new LinkedHashMap<>();
        GameData.Block block = GameData.get().blocks().get(id.substring(id.indexOf(':') + 1));
        if (block == null) return result;
        for (var property : block.values().entrySet()) {
            List<String> values = property.getValue();
            String kind = "Enum";
            List<Object> typed = new ArrayList<>(values);
            if (values.stream().allMatch(value -> value.equals("true") || value.equals("false"))) { kind = "Boolean"; typed.replaceAll(value -> Boolean.valueOf((String) value)); }
            else if (values.stream().allMatch(value -> value.matches("\\d+"))) { kind = "Integer"; typed.replaceAll(value -> Integer.valueOf((String) value)); }
            else if (property.getKey().equals("facing")) {
                kind = "Directional";
                for (int index = 0; index < typed.size(); index++) typed.set(index, constant(loader, "util.Direction", values.get(index).toUpperCase(Locale.ROOT)));
            }
            result.put(property.getKey(), type(loader, "registry.state." + kind + "Property").getConstructor(String.class, List.class).newInstance(property.getKey(), List.copyOf(typed)));
        }
        return result;
    }
}
