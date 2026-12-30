package dev.unifiedinbox.app;

import android.app.Notification;
import android.app.NotificationChannel;
import android.app.NotificationManager;
import android.app.PendingIntent;
import android.app.Service;
import android.content.Context;
import android.content.Intent;
import android.content.pm.ServiceInfo;
import android.os.Build;
import android.os.IBinder;

/**
 * Keeps this app's process alive while it is not on screen, so the connection to the relay stays
 * open and a message arrives when it is sent rather than the next time the app is opened.
 *
 * <p>Android will take a backgrounded process away at any moment; a foreground service is the
 * supported way to say "this is work the person asked for, keep it". The notification it carries is
 * deliberately as quiet as the platform allows - minimum importance, no sound, no vibration, no
 * badge, not dismissible - because it says one thing: the connection is up.
 *
 * <p>The type is {@code specialUse}, not {@code dataSync}. A {@code dataSync} service is limited to
 * a few hours a day and this connection has no end time; {@code specialUse} has no such limit and
 * asks the manifest to say in one sentence what the service is for, which it does.
 *
 * <p>Nothing here is allowed to fail the app. A refused service means the socket lives only while
 * the app is open, which is how the app worked before, and the boot log says which happened.
 */
public class SocketService extends Service {
    /** The notification channel, created once on the first start. */
    private static final String CHANNEL = "connection";
    /** The id of the permanent notification. */
    private static final int NOTIFICATION_ID = 41;
    /** How long to wait before asking again, so a reconnect loop cannot spam the platform. */
    private static final long ASK_AGAIN_MS = 60_000L;
    private static long lastAsked = 0L;

    /**
     * Start the service if it is not already running. Called from Rust, on the socket's own thread.
     *
     * <p>Idempotent: starting a running service only delivers another {@code onStartCommand}, which
     * re-posts the same notification. That is what makes it safe to call on every reconnect.
     */
    public static void ensureStarted(Context context) {
        long now = System.currentTimeMillis();
        if (now - lastAsked < ASK_AGAIN_MS) {
            return;
        }
        lastAsked = now;
        try {
            Intent intent = new Intent(context, SocketService.class);
            context.startForegroundService(intent);
            bootLog("service: start requested");
        } catch (Throwable failure) {
            bootLog("service: could not be requested: " + failure);
        }
    }

    @Override
    public int onStartCommand(Intent intent, int flags, int startId) {
        try {
            NotificationManager manager =
                (NotificationManager) getSystemService(NOTIFICATION_SERVICE);
            if (manager != null) {
                NotificationChannel channel = new NotificationChannel(
                    CHANNEL,
                    "الاتصال بالسيرفر",
                    NotificationManager.IMPORTANCE_MIN
                );
                channel.setDescription("بتفضل مفتوحة عشان الرسايل توصل أول ما تجي");
                channel.setSound(null, null);
                channel.enableVibration(false);
                channel.setShowBadge(false);
                manager.createNotificationChannel(channel);
            }

            Intent open = new Intent(this, MainActivity.class);
            open.setFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP);
            PendingIntent pending = PendingIntent.getActivity(
                this,
                0,
                open,
                PendingIntent.FLAG_UPDATE_CURRENT | PendingIntent.FLAG_IMMUTABLE
            );

            Notification notification = new Notification.Builder(this, CHANNEL)
                .setSmallIcon(android.R.drawable.stat_notify_chat)
                .setContentTitle("متصل")
                .setContentText("الرسايل بتوصل أول ما تجي")
                .setContentIntent(pending)
                .setOngoing(true)
                .setOnlyAlertOnce(true)
                .setShowWhen(false)
                // Silence comes from the channel above (minimum importance, no sound, no
                // vibration), which is the only thing Android honours from API 26 on.
                .setPriority(Notification.PRIORITY_MIN)
                .build();

            if (Build.VERSION.SDK_INT >= 34) {
                startForeground(
                    NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE
                );
            } else {
                startForeground(NOTIFICATION_ID, notification);
            }
            bootLog("service: running in the foreground");
        } catch (Throwable failure) {
            bootLog("service: could not run in the foreground: " + failure);
        }
        // Sticky: if Android takes the process away anyway, it brings the service back.
        return START_STICKY;
    }

    @Override
    public IBinder onBind(Intent intent) {
        return null;
    }

    @Override
    public void onDestroy() {
        bootLog("service: destroyed");
        super.onDestroy();
    }

    /** The same file the activity and Rust write to, so one file tells the whole story. */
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
}
