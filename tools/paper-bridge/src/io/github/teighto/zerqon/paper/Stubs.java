package io.github.teighto.zerqon.paper;

import java.lang.classfile.ClassFile;
import java.lang.classfile.CodeBuilder;
import java.lang.classfile.TypeKind;
import java.lang.constant.ClassDesc;
import java.lang.constant.ConstantDescs;
import java.lang.constant.MethodTypeDesc;
import java.lang.invoke.MethodHandles;
import java.lang.invoke.MethodType;
import java.lang.reflect.Constructor;
import java.lang.reflect.InvocationTargetException;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.HashSet;
import java.util.List;
import java.util.Map;
import java.util.Set;
import java.util.concurrent.ConcurrentHashMap;
import java.util.concurrent.atomic.AtomicInteger;

/**
 * Completes the hand-written half of a Bukkit type. The API has hundreds of methods per interface;
 * a class implements the ones the server supports and stays abstract, and the rest is generated here.
 * A generated method calls {@code dispatch(String, Object[])} when the class has one, otherwise it
 * reports the exact API method that is missing.
 */
public final class Stubs {
    private static final Map<List<Class<?>>, Class<?>> COMPLETED = new ConcurrentHashMap<>();
    private static final String HANDLER = "zerqonHandler";
    private static final AtomicInteger SEQUENCE = new AtomicInteger();
    private static final ClassDesc SELF = ClassDesc.of(Stubs.class.getName());
    private static final ClassDesc UNSUPPORTED = ClassDesc.of(UnsupportedOperationException.class.getName());
    private static final MethodTypeDesc DISPATCH = MethodTypeDesc.of(ConstantDescs.CD_Object, ConstantDescs.CD_String, ConstantDescs.CD_Object.arrayType());

    private static final MethodTypeDesc HANDLE = MethodTypeDesc.of(ConstantDescs.CD_Object, ConstantDescs.CD_Object, ConstantDescs.CD_String, ConstantDescs.CD_Object.arrayType());

    private Stubs() {}

    /** A JSON object from name and value pairs. Null values are kept out. */
    public static com.google.gson.JsonObject fields(Object... fields) { com.google.gson.JsonObject result = Outbox.action("", fields); result.remove("action"); return result; }

    public static UnsupportedOperationException unsupported(String member) {
        return new UnsupportedOperationException("Zerqon Paper API is not implemented: " + member);
    }

    /** Answers every abstract method of a type that has no hand-written half. */
    @FunctionalInterface
    public interface Handler { Object call(Object self, String name, Object[] arguments); }

    /** An instance of an abstract class whose missing methods all go to {@code handler}. */
    public static <T> T handled(Class<T> base, Handler handler) {
        Class<?> type = complete(base, List.of(Handler.class));
        try {
            T value = base.cast(type.getConstructor().newInstance());
            type.getField(HANDLER).set(value, handler);
            return value;
        } catch (ReflectiveOperationException failure) { throw new IllegalStateException(failure); }
    }

    public static <T> T create(Class<T> base, List<Class<?>> interfaces, Object... arguments) {
        Class<?> type = complete(base, interfaces);
        for (Constructor<?> constructor : type.getConstructors()) {
            if (!accepts(constructor.getParameterTypes(), arguments)) continue;
            try { return base.cast(constructor.newInstance(arguments)); }
            catch (InvocationTargetException failure) {
                if (failure.getCause() instanceof RuntimeException cause) throw cause;
                if (failure.getCause() instanceof Error cause) throw cause;
                throw new IllegalStateException(failure.getCause());
            } catch (ReflectiveOperationException failure) { throw new IllegalStateException(failure); }
        }
        throw new IllegalArgumentException("No matching constructor in " + base.getName());
    }

    public static <T> T create(Class<T> base, Object... arguments) { return create(base, List.of(), arguments); }

    private static boolean accepts(Class<?>[] parameters, Object[] arguments) {
        if (parameters.length != arguments.length) return false;
        for (int index = 0; index < parameters.length; index++) {
            Class<?> parameter = MethodType.methodType(parameters[index]).wrap().returnType();
            if (arguments[index] == null ? parameters[index].isPrimitive() : !parameter.isInstance(arguments[index])) return false;
        }
        return true;
    }

    private static Class<?> complete(Class<?> base, List<Class<?>> interfaces) {
        List<Class<?>> key = new ArrayList<>(interfaces);
        key.addFirst(base);
        Class<?> known = COMPLETED.get(key);
        if (known != null) return known;
        synchronized (Stubs.class) {
            return COMPLETED.computeIfAbsent(List.copyOf(key), ignored -> generate(base, interfaces));
        }
    }

    private static Class<?> generate(Class<?> base, List<Class<?>> interfaces) {
        Map<String, Method> missing = new HashMap<>();
        Set<String> present = new HashSet<>();
        List<Class<?>> sources = new ArrayList<>(interfaces);
        sources.addFirst(base);
        for (Class<?> source : sources) {
            for (Method method : source.getMethods()) {
                String signature = method.getName() + MethodType.methodType(method.getReturnType(), method.getParameterTypes()).toMethodDescriptorString();
                if (Modifier.isAbstract(method.getModifiers())) missing.putIfAbsent(signature, method);
                else present.add(signature);
            }
        }
        missing.keySet().removeAll(present);
        boolean handled = interfaces.contains(Handler.class);
        boolean dispatches = !handled && dispatches(base);
        if (handled) missing.values().removeIf(method -> method.getDeclaringClass() == Handler.class);
        // Paper turned some abstract classes into interfaces, which have no constructor of their own.
        List<Class<?>> declared = (base.isInterface() ? sources : interfaces).stream().filter(type -> type != Handler.class).toList();
        ClassDesc owner = descriptor(base), parent = base.isInterface() ? ConstantDescs.CD_Object : owner;
        ClassDesc name = ClassDesc.of(base.getName() + "$Complete" + SEQUENCE.incrementAndGet());
        byte[] bytes = ClassFile.of().build(name, builder -> {
            builder.withFlags(ClassFile.ACC_PUBLIC | ClassFile.ACC_FINAL | ClassFile.ACC_SUPER | ClassFile.ACC_SYNTHETIC);
            builder.withSuperclass(parent);
            builder.withInterfaceSymbols(declared.stream().map(Stubs::descriptor).toList());
            if (handled) builder.withField(HANDLER, descriptor(Handler.class), ClassFile.ACC_PUBLIC);
            if (base.isInterface()) builder.withMethodBody(ConstantDescs.INIT_NAME, ConstantDescs.MTD_void, ClassFile.ACC_PUBLIC, code -> code.aload(0).invokespecial(parent, ConstantDescs.INIT_NAME, ConstantDescs.MTD_void).return_());
            for (Constructor<?> constructor : base.getDeclaredConstructors()) {
                if (Modifier.isPrivate(constructor.getModifiers())) continue;
                MethodTypeDesc type = descriptor(MethodType.methodType(void.class, constructor.getParameterTypes()));
                builder.withMethodBody(ConstantDescs.INIT_NAME, type, ClassFile.ACC_PUBLIC, code -> {
                    code.aload(0);
                    for (int index = 0; index < type.parameterCount(); index++) code.loadLocal(TypeKind.from(type.parameterType(index)), code.parameterSlot(index));
                    code.invokespecial(owner, ConstantDescs.INIT_NAME, type).return_();
                });
            }
            for (Method method : missing.values()) {
                MethodType type = MethodType.methodType(method.getReturnType(), method.getParameterTypes());
                builder.withMethodBody(method.getName(), descriptor(type), ClassFile.ACC_PUBLIC, code -> {
                    if (dispatches || handled) dispatch(code, owner, handled ? name : null, method.getName(), type);
                    else code.ldc(label(method)).invokestatic(SELF, "unsupported", MethodTypeDesc.of(UNSUPPORTED, ConstantDescs.CD_String)).athrow();
                });
            }
        });
        try { return MethodHandles.privateLookupIn(base, MethodHandles.lookup()).defineClass(bytes); }
        catch (IllegalAccessException failure) { throw new IllegalStateException(failure); }
    }

    private static boolean dispatches(Class<?> type) {
        for (Class<?> current = type; current != null; current = current.getSuperclass()) {
            try { current.getDeclaredMethod("dispatch", String.class, Object[].class); return true; }
            catch (NoSuchMethodException next) { continue; }
        }
        return false;
    }

    private static void dispatch(CodeBuilder code, ClassDesc owner, ClassDesc handled, String name, MethodType type) {
        code.aload(0);
        if (handled != null) code.getfield(handled, HANDLER, descriptor(Handler.class)).aload(0);
        code.ldc(name).loadConstant(type.parameterCount()).anewarray(ConstantDescs.CD_Object);
        for (int index = 0; index < type.parameterCount(); index++) {
            Class<?> parameter = type.parameterType(index);
            code.dup().loadConstant(index).loadLocal(TypeKind.from(parameter), code.parameterSlot(index));
            if (parameter.isPrimitive()) {
                Class<?> boxed = MethodType.methodType(parameter).wrap().returnType();
                code.invokestatic(descriptor(boxed), "valueOf", descriptor(MethodType.methodType(boxed, parameter)));
            }
            code.aastore();
        }
        if (handled == null) code.invokevirtual(owner, "dispatch", DISPATCH);
        else code.invokeinterface(descriptor(Handler.class), "call", HANDLE);
        Class<?> result = type.returnType();
        if (result == void.class) code.pop().return_();
        else if (!result.isPrimitive()) code.checkcast(descriptor(result)).areturn();
        else {
            Class<?> boxed = MethodType.methodType(result).wrap().returnType();
            code.checkcast(descriptor(boxed)).invokevirtual(descriptor(boxed), result.getName() + "Value", descriptor(MethodType.methodType(result))).return_(TypeKind.from(result));
        }
    }

    private static String label(Method method) {
        List<String> parameters = new ArrayList<>();
        for (Class<?> parameter : method.getParameterTypes()) parameters.add(parameter.getSimpleName());
        return method.getDeclaringClass().getSimpleName() + "." + method.getName() + "(" + String.join(", ", parameters) + ")";
    }
    private static ClassDesc descriptor(Class<?> type) { return type.describeConstable().orElseThrow(); }
    private static MethodTypeDesc descriptor(MethodType type) { return type.describeConstable().orElseThrow(); }
}
