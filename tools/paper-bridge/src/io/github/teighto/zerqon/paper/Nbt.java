package io.github.teighto.zerqon.paper;

import java.io.ByteArrayInputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataInput;
import java.io.DataInputStream;
import java.io.DataOutput;
import java.io.DataOutputStream;
import java.io.IOException;
import java.util.ArrayList;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Minecraft's binary tag format, with plain Java values: numbers, strings, arrays, lists and maps. */
public final class Nbt {
    private static final int DEPTH = 512;
    private Nbt() {}

    /** An unnamed compound, as items carry it. */
    public static Map<String, Object> read(byte[] bytes) {
        try {
            DataInputStream input = new DataInputStream(new ByteArrayInputStream(bytes));
            if (input.readByte() != 10) throw new IOException("Not a compound");
            return compound(input, 0);
        } catch (IOException invalid) { throw new IllegalArgumentException("Invalid NBT: " + invalid.getMessage(), invalid); }
    }
    public static byte[] write(Map<String, Object> value) {
        try {
            ByteArrayOutputStream bytes = new ByteArrayOutputStream();
            DataOutputStream output = new DataOutputStream(bytes);
            output.writeByte(10);
            payload(output, value, 0);
            return bytes.toByteArray();
        } catch (IOException invalid) { throw new IllegalArgumentException("Cannot write NBT: " + invalid.getMessage(), invalid); }
    }

    private static Map<String, Object> compound(DataInput input, int depth) throws IOException {
        Map<String, Object> result = new LinkedHashMap<>();
        for (byte type = input.readByte(); type != 0; type = input.readByte()) { String name = input.readUTF(); result.put(name, payload(input, type, depth + 1)); }
        return result;
    }
    private static int length(DataInput input) throws IOException {
        int length = input.readInt();
        if (length < 0 || length > 16_777_216) throw new IOException("Bad length " + length);
        return length;
    }
    private static Object payload(DataInput input, byte type, int depth) throws IOException {
        if (depth > DEPTH) throw new IOException("Too deep");
        return switch (type) {
            case 1 -> input.readByte();
            case 2 -> input.readShort();
            case 3 -> input.readInt();
            case 4 -> input.readLong();
            case 5 -> input.readFloat();
            case 6 -> input.readDouble();
            case 7 -> { byte[] value = new byte[length(input)]; input.readFully(value); yield value; }
            case 8 -> input.readUTF();
            case 9 -> {
                byte element = input.readByte();
                int size = length(input);
                List<Object> values = new ArrayList<>(Math.min(size, 1024));
                for (int index = 0; index < size; index++) values.add(payload(input, element, depth + 1));
                yield values;
            }
            case 10 -> compound(input, depth);
            case 11 -> { int[] value = new int[length(input)]; for (int index = 0; index < value.length; index++) value[index] = input.readInt(); yield value; }
            case 12 -> { long[] value = new long[length(input)]; for (int index = 0; index < value.length; index++) value[index] = input.readLong(); yield value; }
            default -> throw new IOException("Unknown tag " + type);
        };
    }
    public static byte type(Object value) {
        return switch (value) {
            case Byte ignored -> 1; case Short ignored -> 2; case Integer ignored -> 3; case Long ignored -> 4; case Float ignored -> 5; case Double ignored -> 6;
            case byte[] ignored -> 7; case String ignored -> 8; case List<?> ignored -> 9; case Map<?, ?> ignored -> 10; case int[] ignored -> 11; case long[] ignored -> 12;
            default -> throw new IllegalArgumentException("Not an NBT value: " + value.getClass());
        };
    }
    private static void payload(DataOutput output, Object value, int depth) throws IOException {
        if (depth > DEPTH) throw new IOException("Too deep");
        switch (value) {
            case Byte number -> output.writeByte(number);
            case Short number -> output.writeShort(number);
            case Integer number -> output.writeInt(number);
            case Long number -> output.writeLong(number);
            case Float number -> output.writeFloat(number);
            case Double number -> output.writeDouble(number);
            case String text -> output.writeUTF(text);
            case byte[] array -> { output.writeInt(array.length); output.write(array); }
            case int[] array -> { output.writeInt(array.length); for (int number : array) output.writeInt(number); }
            case long[] array -> { output.writeInt(array.length); for (long number : array) output.writeLong(number); }
            case List<?> list -> {
                output.writeByte(list.isEmpty() ? 0 : type(list.getFirst()));
                output.writeInt(list.size());
                for (Object element : list) { if (type(element) != type(list.getFirst())) throw new IOException("Mixed list"); payload(output, element, depth + 1); }
            }
            case Map<?, ?> map -> {
                for (var entry : map.entrySet()) { output.writeByte(type(entry.getValue())); output.writeUTF((String) entry.getKey()); payload(output, entry.getValue(), depth + 1); }
                output.writeByte(0);
            }
            default -> throw new IOException("Not an NBT value: " + value.getClass());
        }
    }
    /** A copy that shares nothing with the original. */
    @SuppressWarnings("unchecked")
    public static <T> T copy(T value) {
        return (T) switch (value) {
            case Map<?, ?> map -> { Map<String, Object> result = new LinkedHashMap<>(); map.forEach((key, item) -> result.put((String) key, copy(item))); yield result; }
            case List<?> list -> { List<Object> result = new ArrayList<>(list.size()); for (Object item : list) result.add(copy(item)); yield result; }
            case byte[] array -> array.clone();
            case int[] array -> array.clone();
            case long[] array -> array.clone();
            default -> value;
        };
    }
}
