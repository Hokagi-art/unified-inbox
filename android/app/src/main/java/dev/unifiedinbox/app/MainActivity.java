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
    /**
     * The keyboard height in pixels, handed to Rust.
     *
     * Slint's safe-area insets carry the system bars, not the keyboard, so without this the composer
     * sat behind the keyboard and the message list kept the height the keyboard was covering.
     */
    private static native void nativeImeInset(int px);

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
    /** The notification channel a message arrives in, created once. */
    private static final String MESSAGES_CHANNEL = "messages";
    /** The activity, for the static entry point Rust calls. */
    private static MainActivity current;

    /**
     * Post one notification for a message that arrived while the app is running.
     *
     * Called from Rust after a sync that stored something new. Every failure is logged and
     * swallowed: a notification that cannot be shown must never be the reason a message is lost,
     * and the message is already in the conversation by the time this is called.
     */
    static void notifyMessage(String title, String body) {
        MainActivity activity = current;
        if (activity == null) {
            bootLog("notify: no activity to post from");
            return;
        }
        try {
            android.app.NotificationManager manager =
                (android.app.NotificationManager) activity.getSystemService(NOTIFICATION_SERVICE);
            if (manager == null) {
                bootLog("notify: no notification service");
                return;
            }
            android.app.NotificationChannel channel = new android.app.NotificationChannel(
                MESSAGES_CHANNEL,
                "Messages",
                android.app.NotificationManager.IMPORTANCE_DEFAULT
            );
            manager.createNotificationChannel(channel);

            android.content.Intent open = new android.content.Intent(
                activity,
                MainActivity.class
            );
            open.setFlags(android.content.Intent.FLAG_ACTIVITY_SINGLE_TOP);
            android.app.PendingIntent pending = android.app.PendingIntent.getActivity(
                activity,
                0,
                open,
                android.app.PendingIntent.FLAG_UPDATE_CURRENT | android.app.PendingIntent.FLAG_IMMUTABLE
            );
            android.app.Notification notification = new android.app.Notification.Builder(
                activity,
                MESSAGES_CHANNEL
            )
                .setSmallIcon(android.R.drawable.stat_notify_chat)
                .setContentTitle(title)
                .setContentText(body)
                .setContentIntent(pending)
                .setAutoCancel(true)
                .build();
            manager.notify((int) (System.currentTimeMillis() & 0x7fffffff), notification);
            bootLog("notify: posted for " + title);
        } catch (Throwable failure) {
            bootLog("notify: could not post: " + failure);
        }
    }

    @Override
    protected void onCreate(Bundle savedInstanceState) {
        super.onCreate(savedInstanceState);
        current = this;
        // Android 13 and later will not show a notification until the person allows it, and the ask
        // has to come from the activity. A refusal is not fatal: the message is still in the app.
        if (android.os.Build.VERSION.SDK_INT >= 33
            && checkSelfPermission("android.permission.POST_NOTIFICATIONS")
                != android.content.pm.PackageManager.PERMISSION_GRANTED) {
            requestPermissions(new String[] { "android.permission.POST_NOTIFICATIONS" }, 1);
        }
        // The window is edge to edge, so Android does not resize it for the keyboard: it only
        // reports the IME inset, and someone has to apply it. This is that report.
        getWindow().getDecorView().setOnApplyWindowInsetsListener((view, insets) -> {
            int px;
            if (android.os.Build.VERSION.SDK_INT >= 30) {
                px = insets.getInsets(android.view.WindowInsets.Type.ime()).bottom;
            } else {
                px = insets.getSystemWindowInsetBottom();
            }
            try {
                nativeImeInset(px);
            } catch (Throwable failure) {
                bootLog("keyboard: the IME inset could not be reported: " + failure);
            }
            return insets;
        });
    }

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

    /** Say, in words a person can read, why a picture did not produce a code. */
    private static native void nativeScanProblem(String message);

    /** The picker came back with a picture, so the boot log can say the tap reached it. */
    private static native void nativePhotoChosen();

    /** One line about the photo route, into the boot log where a person can send it. */
    private static native void nativeLogLine(String message);

    /**
     * The activity is visible again. Rust repaints what changed while it was away: the sync keeps
     * running with the app stopped, so a message and its photo can arrive unseen, and Android draws
     * nothing at all while the activity is stopped.
     */
    private static native void nativeResumed();

    /** The activity is going away. Rust stops its pull timer until {@link #nativeResumed()}. */
    private static native void nativePaused();

    /** The name the Downloads copy appears under, so a person can find it by name. */
    private static final String BOOT_LOG_NAME = "zajel-boot-log.txt";

    /**
     * Keep a copy of the boot log where a file manager can actually open it.
     *
     * On Android 11 and later a file manager cannot browse {@code Android/data}, which is where the
     * other copy lives: HyperOS answers "Can't access items" there. The public Downloads collection
     * is a normal folder, indexed by MediaStore, so this copy appears in the file manager beside any
     * downloaded file and can be opened and shared with no cable and no root.
     *
     * Called from Rust once per boot line, with every line so far, so the file is complete at every
     * moment rather than only at the end. It must never throw and never stop a boot: everything here
     * is caught, and a failure leaves the other copy untouched.
     */
    void writeBootLogToDownloads(String text) {
        // MediaStore.Downloads is API 29 and up. Below that the other copy is all there is.
        if (android.os.Build.VERSION.SDK_INT < 29) return;
        try {
            android.content.ContentResolver resolver = getContentResolver();
            android.net.Uri collection = android.provider.MediaStore.Downloads.EXTERNAL_CONTENT_URI;
            android.net.Uri target = findBootLog(resolver, collection);
            if (target == null) {
                android.content.ContentValues values = new android.content.ContentValues();
                values.put(android.provider.MediaStore.MediaColumns.DISPLAY_NAME, BOOT_LOG_NAME);
                values.put(android.provider.MediaStore.MediaColumns.MIME_TYPE, "text/plain");
                // DIRECTORY_DOWNLOADS is "Download": the folder the file manager calls Downloads.
                values.put(
                    android.provider.MediaStore.MediaColumns.RELATIVE_PATH,
                    android.os.Environment.DIRECTORY_DOWNLOADS
                );
                target = resolver.insert(collection, values);
            }
            if (target == null) return;
            // "wt" truncates, so the file always holds exactly the lines written so far.
            java.io.OutputStream out = resolver.openOutputStream(target, "wt");
            if (out == null) return;
            try {
                out.write(text.getBytes(java.nio.charset.StandardCharsets.UTF_8));
                out.flush();
            } finally {
                out.close();
            }
        } catch (Throwable ignored) {
            // Deliberately silent: a diagnostic that can stop the app is worse than no diagnostic.
        }
    }

    /** The existing Downloads copy of the boot log, so two boots do not leave two files. */
    private static android.net.Uri findBootLog(
        android.content.ContentResolver resolver,
        android.net.Uri collection
    ) {
        try (
            android.database.Cursor cursor = resolver.query(
                collection,
                new String[] { android.provider.MediaStore.MediaColumns._ID },
                android.provider.MediaStore.MediaColumns.DISPLAY_NAME + " = ?",
                new String[] { BOOT_LOG_NAME },
                null
            )
        ) {
            if (cursor != null && cursor.moveToFirst()) {
                return android.content.ContentUris.withAppendedId(collection, cursor.getLong(0));
            }
        } catch (Throwable ignored) {
            // No existing row is the same as not finding one: insert a new file.
        }
        return null;
    }

    /** Open the camera and scan one QR code. Called from Rust. */
    public void startScan() {
        IntentIntegrator integrator = new IntentIntegrator(this);
        integrator.setDesiredBarcodeFormats(IntentIntegrator.QR_CODE);
        integrator.setPrompt("");
        integrator.setBeepEnabled(false);
        // Locked, so the capture screen stays in the orientation the app is in. Unlocked, it
        // followed the device and the preview was drawn in landscape on a phone held upright.
        integrator.setOrientationLocked(true);
        // The library asks for the camera permission itself, at the moment of scanning. A refusal
        // comes back as a cancelled result, and the pasted-link field stays where it is.
        integrator.initiateScan();
    }

    /** Where the photo route's result arrives. Distinct from the scanner library's own request. */
    private static final int PICK_QR_PHOTO = 0x5c4a;

    /**
     * Let a person pick a picture of a code instead of pointing the camera at one.
     *
     * The pairing code is often already on the device, in a screenshot or a photo of another screen.
     * The image is read here, on the phone: nothing is uploaded and the app keeps no copy.
     */
    void pickPhotoForQr() {
        try {
            // The document picker, in this app's own task, not the separate-task photo picker that
            // ACTION_PICK_IMAGES opens. On this phone the separate-task picker took the activity
            // down with it: the app was destroyed, its event loop returned, and the launcher
            // restarted it from scratch, so the tap looked like an exit.
            Intent intent = new Intent(Intent.ACTION_OPEN_DOCUMENT);
            intent.addCategory(Intent.CATEGORY_OPENABLE);
            intent.setType("image/*");
            intent.putExtra(Intent.EXTRA_MIME_TYPES, new String[] {"image/*"});
            // No storage permission is wanted: the picker grants this app read on the one item it
            // returns, and nothing else.
            intent.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION);
            nativeLogLine(
                "photo: launching " + intent.getAction() + " type=" + intent.getType()
                    + " thread=" + Thread.currentThread().getName()
            );
            startActivityForResult(intent, PICK_QR_PHOTO);
        } catch (android.content.ActivityNotFoundException missing) {
            nativeLogLine("photo: no document picker on this phone: " + missing);
            nativeScanProblem("This phone has no picker the app can open.");
        } catch (Throwable failure) {
            nativeLogLine("photo: the picker could not be started: " + failure);
            nativeScanProblem("The photo picker could not be opened.");
        }
    }

    /**
     * Decode a picture that is already on the device. The probe leg calls this directly with a path,
     * which is the same decode the picker's result goes through.
     */
    void decodePhotoFromPath(String path) {
        if (path == null || path.isEmpty()) {
            nativeScanProblem("No image was given to read.");
            return;
        }
        decodePhoto(() -> getContentResolver().openInputStream(android.net.Uri.fromFile(new java.io.File(path))));
    }

    /**
     * Decode a picture shipped in the app's own assets. The probe leg's route: a real PNG file on
     * the device, read through the same decode as a picked photo, with no storage permission and
     * nothing pushed into shared storage.
     */
    void decodePhotoFromAsset(String name) {
        if (name == null || name.isEmpty()) {
            nativeScanProblem("No image was given to read.");
            return;
        }
        decodePhoto(() -> getAssets().open(name));
    }

    /** Opens the picture's bytes. Two passes are needed, so this can be called twice. */
    private interface StreamOpener {
        java.io.InputStream open() throws java.io.IOException;
    }

    /** Read the picture off the UI thread, then say which of the three things happened. */
    private void decodePhoto(StreamOpener opener) {
        new Thread(() -> {
            PhotoOutcome outcome = readQrFrom(opener);
            if (!outcome.readable) {
                nativeScanProblem("That image could not be read.");
            } else if (outcome.text == null) {
                nativeScanProblem("No QR code was found in that image.");
            } else {
                deliverScanResult(outcome.text);
            }
        }, "qr-photo").start();
    }

    /** What reading one picture produced: whether it could be read at all, and the code if any. */
    private static final class PhotoOutcome {
        final boolean readable;
        final String text;

        PhotoOutcome(boolean readable, String text) {
            this.readable = readable;
            this.text = text;
        }
    }

    /**
     * Read a picture into a bitmap small enough to decode, then look for a QR code in it.
     *
     * Downsampling first is not an optimisation: a 12 megapixel photo is about 48 MB as a bitmap,
     * and the app would be killed on a phone with little memory left. The bounds pass reads only the
     * header, so the full image is never allocated.
     */
    private PhotoOutcome readQrFrom(StreamOpener opener) {
        java.io.InputStream stream = null;
        try {
            android.graphics.BitmapFactory.Options bounds = new android.graphics.BitmapFactory.Options();
            bounds.inJustDecodeBounds = true;
            stream = opener.open();
            if (stream == null) return new PhotoOutcome(false, null);
            android.graphics.BitmapFactory.decodeStream(stream, null, bounds);
            stream.close();
            stream = null;
            if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return new PhotoOutcome(false, null);

            int sample = 1;
            while (bounds.outWidth / sample > 1600 || bounds.outHeight / sample > 1600) {
                sample *= 2;
            }
            android.graphics.BitmapFactory.Options options = new android.graphics.BitmapFactory.Options();
            options.inSampleSize = sample;
            options.inPreferredConfig = android.graphics.Bitmap.Config.ARGB_8888;
            stream = opener.open();
            if (stream == null) return new PhotoOutcome(false, null);
            android.graphics.Bitmap bitmap = android.graphics.BitmapFactory.decodeStream(stream, null, options);
            if (bitmap == null) return new PhotoOutcome(false, null);
            try {
                return new PhotoOutcome(true, decodeQrFromBitmap(bitmap));
            } finally {
                bitmap.recycle();
            }
        } catch (Throwable failure) {
            // The words on screen stay short, but the reason goes to the log: "could not be read"
            // with nothing behind it is the kind of message that costs an hour.
            android.util.Log.e("UnifiedInbox", "qr photo: could not read the picture", failure);
            return new PhotoOutcome(false, null);
        } finally {
            if (stream != null) {
                try {
                    stream.close();
                } catch (Throwable ignored) {
                }
            }
        }
    }

    /**
     * Look for a QR code in one bitmap, trying the four upright rotations.
     *
     * A photo of a screen is often rotated, and zxing does not rotate for you: a code that decodes
     * after a quarter turn would otherwise be reported as no code at all.
     */
    private static String decodeQrFromBitmap(android.graphics.Bitmap source) {
        int[] rotations = {0, 90, 180, 270};
        for (int degrees : rotations) {
            android.graphics.Bitmap candidate = source;
            try {
                if (degrees != 0) {
                    android.graphics.Matrix matrix = new android.graphics.Matrix();
                    matrix.postRotate(degrees);
                    candidate = android.graphics.Bitmap.createBitmap(
                        source, 0, 0, source.getWidth(), source.getHeight(), matrix, true
                    );
                }
                int width = candidate.getWidth();
                int height = candidate.getHeight();
                int[] pixels = new int[width * height];
                candidate.getPixels(pixels, 0, width, 0, 0, width, height);
                com.google.zxing.RGBLuminanceSource luminance =
                    new com.google.zxing.RGBLuminanceSource(width, height, pixels);
                com.google.zxing.BinaryBitmap binary =
                    new com.google.zxing.BinaryBitmap(new com.google.zxing.common.HybridBinarizer(luminance));
                java.util.Map<com.google.zxing.DecodeHintType, Object> hints =
                    new java.util.EnumMap<>(com.google.zxing.DecodeHintType.class);
                hints.put(
                    com.google.zxing.DecodeHintType.POSSIBLE_FORMATS,
                    java.util.Collections.singletonList(com.google.zxing.BarcodeFormat.QR_CODE)
                );
                hints.put(com.google.zxing.DecodeHintType.TRY_HARDER, Boolean.TRUE);
                com.google.zxing.MultiFormatReader reader = new com.google.zxing.MultiFormatReader();
                reader.setHints(hints);
                try {
                    return reader.decode(binary).getText();
                } catch (com.google.zxing.NotFoundException notFound) {
                    // Not in this rotation; the next one is tried.
                } finally {
                    reader.reset();
                }
            } catch (Throwable failure) {
                // A rotation that cannot be built is not fatal: try the next one.
            } finally {
                if (candidate != source) candidate.recycle();
            }
        }
        return null;
    }

    // Each of these says so in the boot log: the log from a phone is the only account of the
    // lifecycle we get, and the photo picker's round trip depends on all of it.
    @Override
    protected void onStart() {
        super.onStart();
        nativeLogLine("life: onStart");
        nativeResumed();
    }

    @Override
    protected void onResume() {
        super.onResume();
        nativeLogLine("life: onResume");
        nativeResumed();
    }

    @Override
    protected void onPause() {
        nativeLogLine("life: onPause");
        nativePaused();
        super.onPause();
    }

    @Override
    protected void onStop() {
        nativeLogLine("life: onStop");
        super.onStop();
    }

    @Override
    protected void onDestroy() {
        nativeLogLine("life: onDestroy");
        super.onDestroy();
    }

    @Override
    protected void onActivityResult(int requestCode, int resultCode, Intent data) {
        if (requestCode == PICK_QR_PHOTO) {
            // Every branch says which one it took: a tap that comes back with nothing is the hardest
            // thing to read from a log that only reports the end.
            nativeLogLine(
                "photo: result fired requestCode=" + requestCode + " resultCode=" + resultCode
                    + " data=" + (data == null ? "null" : String.valueOf(data.getData()))
            );
            if (resultCode != RESULT_OK || data == null || data.getData() == null) {
                nativeLogLine("photo: nothing was picked");
                return;
            }
            nativePhotoChosen();
            decodePhoto(() -> getContentResolver().openInputStream(data.getData()));
            return;
        }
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
