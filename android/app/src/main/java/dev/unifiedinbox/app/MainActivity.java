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
    /** Hand a decoded string to Rust. One entry point, whether the camera or a test stub called. */
    static void deliverScanResult(String text) {
        nativeScanResult(text);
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
