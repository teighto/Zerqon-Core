package io.github.teighto.zerqon.paper;

import java.lang.classfile.ClassFile;
import java.lang.classfile.ClassTransform;
import java.lang.classfile.CodeTransform;
import java.lang.classfile.MethodModel;
import java.lang.classfile.Opcode;
import java.lang.classfile.instruction.InvokeInstruction;
import java.lang.constant.ClassDesc;
import java.lang.constant.MethodTypeDesc;
import java.util.Map;
import java.util.concurrent.ConcurrentHashMap;

/**
 * Plugins compiled against older API versions. Some classes and enums are interfaces now, and the JVM
 * refuses a call instruction of the wrong kind, so those calls are rewritten while a class loads.
 */
final class OldBytecode {
    private static final Map<String, Boolean> INTERFACES = new ConcurrentHashMap<>();
    private OldBytecode() {}

    static byte[] adapt(byte[] bytes, String name) {
        try {
            ClassFile files = ClassFile.of(ClassFile.ClassHierarchyResolverOption.of(java.lang.classfile.ClassHierarchyResolver.defaultResolver().orElse(ignored -> java.lang.classfile.ClassHierarchyResolver.ClassHierarchyInfo.ofClass(java.lang.constant.ConstantDescs.CD_Object))), ClassFile.StackMapsOption.STACK_MAPS_WHEN_REQUIRED);
            var model = files.parse(bytes);
            boolean old = false;
            for (var method : model.methods()) if (method.code().isPresent()) for (var element : method.code().get()) if (element instanceof InvokeInstruction call && wrong(call)) { old = true; break; }
            if (!old) return bytes;
            CodeTransform code = (builder, element) -> {
                if (element instanceof InvokeInstruction call && wrong(call)) fix(builder, call); else builder.with(element);
            };
            return files.transformClass(model, ClassTransform.transformingMethodBodies((MethodModel method) -> true, code));
        } catch (RuntimeException failure) {
            PaperBridge.log().fine("Leaving " + name + " as it is: " + failure.getMessage());
            return bytes;
        }
    }

    private static boolean wrong(InvokeInstruction call) {
        String owner = call.owner().asInternalName();
        if (!owner.startsWith("org/bukkit/") || call.opcode() == Opcode.INVOKESPECIAL) return false;
        return call.isInterface() != isInterface(owner);
    }
    private static boolean isInterface(String owner) {
        return INTERFACES.computeIfAbsent(owner, name -> {
            try { return Class.forName(name.replace('/', '.'), false, OldBytecode.class.getClassLoader()).isInterface(); }
            catch (ClassNotFoundException | LinkageError missing) { return null; }
        }) instanceof Boolean value && value;
    }
    private static void fix(java.lang.classfile.CodeBuilder builder, InvokeInstruction call) {
        ClassDesc owner = call.owner().asSymbol();
        String name = call.name().stringValue();
        MethodTypeDesc type = call.typeSymbol();
        boolean face = !call.isInterface();
        if (call.opcode() == Opcode.INVOKESTATIC) builder.invokestatic(owner, name, type, face);
        else if (face) builder.invokeinterface(owner, name, type);
        else builder.invokevirtual(owner, name, type);
    }
}
