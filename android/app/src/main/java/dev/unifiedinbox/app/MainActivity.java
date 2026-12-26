package dev.unifiedinbox.app;

import android.app.NativeActivity;
import android.content.Intent;
import android.os.Bundle;

import com.google.zxing.integration.android.IntentIntegrator;
import com.google.zxing.integration.android.IntentResult;

/**
 * The activity, so a scan result has somewhere to arrive.
 *
 * Android delivers a started-activity result only to an activity we own, and
 * {@code android.app.NativeActivity} is a framework class that cannot be subclassed from Rust. This
 * subclass adds exactly that: one method that opens the camera, and one callback that receives the
 * decoded string. Everything else is still the Rust library the meta-data names.
 *
 * The string goes straight to Rust, which hands it to the same join path a pasted link takes. The
 * scanner is a different way to obtain the string and nothing more.
 */
public class MainActivity extends NativeActivity {
    static {
        // A death on the Java side must leave a line behind, not just Android's own message. The
        // handler is installed before the library is touched, because loading it is one of the two
        // things that can end the process here.
        installCrashLog();
        // NativeActivity opens the library itself with dlopen, which does not register it with this
        // class loader. ART resolves a native method only in the libraries its class loader knows,
        // so without this the call throws UnsatisfiedLinkError ("is the library loaded, e.g.
        // System.loadLibrary?"). Loading it here registers the same file a second way; the framework
        // still starts the Rust main through the lib_name meta-data.
        try {
            System.loadLibrary("unified_inbox_app");
            bootLog("library: unified_inbox_app loaded");
            android.util.Log.i("UnifiedInbox", "library: unified_inbox_app loaded");
        } catch (Throwable failure) {
            // Rethrown, because an app without its library cannot run: the point of catching is the
            // line, which names the file and the reason.
            bootLog("library: unified_inbox_app could not be loaded: " + failure);
            android.util.Log.e(
                "UnifiedInbox",
                "library: unified_inbox_app could not be loaded, so nothing else will run",
                failure
            );
            throw failure;
        }
    }

    /**
     * Append one line to the same boot log the Rust side writes, in the app's external files
     * directory.
     *
     * A person can open that file with a file manager and send it; logcat needs a computer. This
     * runs before the library is loaded, so it cannot use anything the library provides, and it
     * must never be able to fail the app: every error here is swallowed and the app carries on.
     */
    private static void bootLog(String line) {
        java.io.File file = new java.io.File(
            "/storage/emulated/0/Android/data/dev.unifiedinbox.app/files/boot-log.txt"
        );
        try {
            java.io.File parent = file.getParentFile();
            if (parent != null && !parent.exists()) parent.mkdirs();
            try (java.io.FileWriter writer = new java.io.FileWriter(file, true)) {
                writer.write(System.currentTimeMillis() / 1000 + " " + line + "\n");
                writer.flush();
            }
        } catch (Throwable ignored) {
            // Deliberately silent: a diagnostic that can stop the app is worse than no diagnostic.
        }
    }

    /**
     * Log any uncaught exception before the process goes, then let the default handler do its work.
     *
     * A Java exception that crosses into JNI can take the process down with nothing in logcat but
     * the runtime's own line, and a phone that closes before its first frame leaves a person with
     * nothing to report. This is the one line that says what happened.
     */
    private static void installCrashLog() {
        final Thread.UncaughtExceptionHandler previous = Thread.getDefaultUncaughtExceptionHandler();
        Thread.setDefaultUncaughtExceptionHandler((thread, failure) -> {
            bootLog("crash: uncaught on " + thread.getName() + ": " + failure);
            android.util.Log.e(
                "UnifiedInbox",
                "crash: uncaught on " + thread.getName() + ": " + failure,
                failure
            );
            if (previous != null) previous.uncaughtException(thread, failure);
        });
    }

    /**
     * Hand a decoded string to Rust. One entry point, whether the camera or a test stub called.
     *
     * An instance method on purpose: the emulator leg reaches it over JNI, and a static call would
     * make the native side look the class up by name from an attached thread, where the app's own
     * classes are not on the loader it finds.
     */
    void deliverScanResult(String text) {
        try {
            nativeScanResult(text);
        } catch (Throwable failure) {
            // Say it in logcat rather than letting the process die: a missing symbol or a rejected
            // string should read as one line in the log, not as a crash with no reason.
            android.util.Log.e("UnifiedInbox", "the scanned string could not be handed to Rust", failure);
        }
    }

    private static native void nativeScanResult(String text);

    /** Open the camera and scan one QR code. Called from Rust. */
    public void startScan() {
        IntentIntegrator integrator = new IntentIntegrator(this);
        integrator.setDesiredBarcodeFormats(IntentIntegrator.QR_CODE);
        integrator.setPrompt("");
        integrator.setBeepEnabled(false);
        integrator.setOrientationLocked(false);
        // The library asks for the camera permission itself, at the moment of scanning. A refusal
        // comes back as a cancelled result, and the pasted-link field stays where it is.
        integrator.initiateScan();
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        IntentResult result = IntentIntegrator.parseActivityResult(requestCode, resultCode, data);
        if (result != null) {
            String contents = result.getContents();
            if (contents != null && !contents.isEmpty()) {
                deliverScanResult(contents);
            }
            return;
        }
        super.onActivityResult(requestCode, resultCode, data);
    }
}
