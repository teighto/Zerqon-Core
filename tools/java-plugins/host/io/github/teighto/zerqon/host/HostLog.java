package io.github.teighto.zerqon.host;

import java.io.PrintStream;
import java.io.PrintWriter;
import java.io.StringWriter;
import java.util.logging.Formatter;
import java.util.logging.Handler;
import java.util.logging.Level;
import java.util.logging.LogManager;
import java.util.logging.LogRecord;
import java.util.logging.Logger;

/** Sends what plugins log to the server console, one line each, with the level in front. */
final class HostLog extends Handler {
    private final PrintStream output;
    private final Formatter text = new Formatter() { @Override public String format(LogRecord record) { return formatMessage(record); } };
    private HostLog(PrintStream output) { this.output = output; }

    static void install(PrintStream output) {
        LogManager.getLogManager().reset();
        Logger root = Logger.getLogger("");
        root.setLevel(Level.INFO);
        root.addHandler(new HostLog(output));
    }

    @Override public void publish(LogRecord record) {
        if (!isLoggable(record)) return;
        StringBuilder message = new StringBuilder();
        String level = record.getLevel().intValue() >= Level.SEVERE.intValue() ? "[ERROR] " : record.getLevel().intValue() >= Level.WARNING.intValue() ? "[WARN] " : "[INFO] ";
        String body = text.format(record);
        if (record.getThrown() != null) {
            StringWriter trace = new StringWriter();
            record.getThrown().printStackTrace(new PrintWriter(trace));
            body = (body == null ? "" : body) + "\n" + trace;
        }
        for (String line : String.valueOf(body).split("\\R")) message.append(level).append(line).append('\n');
        // One write, so that lines of different threads do not mix.
        output.print(message);
        output.flush();
    }
    @Override public void flush() { output.flush(); }
    @Override public void close() { flush(); }
}
