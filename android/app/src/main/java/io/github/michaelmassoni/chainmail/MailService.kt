package io.github.michaelmassoni.chainmail

import android.app.AlarmManager
import android.app.Notification
import android.app.PendingIntent
import android.app.Service
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.net.ConnectivityManager
import android.net.Network
import android.os.IBinder
import android.os.SystemClock

/**
 * Keeps the process alive, so its connections to the mail servers stay open. The connections
 * themselves belong to the core.
 */
class MailService : Service() {
    private val network = object : ConnectivityManager.NetworkCallback() {
        // The old connections went with the old network, and may take minutes to notice.
        override fun onAvailable(network: Network) = (application as ChainmailApp).check()
    }

    override fun onCreate() {
        super.onCreate()
        val app = application as ChainmailApp
        val notification = Notification.Builder(this, ChainmailApp.CONNECTED)
            .setSmallIcon(R.drawable.ic_mail)
            .setContentTitle("Waiting for new mail")
            .setContentIntent(app.open())
            .setOngoing(true)
            .build()
        startForeground(1, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
        getSystemService(ConnectivityManager::class.java).registerDefaultNetworkCallback(network)
        Waker.schedule(this)
        app.journal.note("Service started")
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int) = START_STICKY

    override fun onDestroy() {
        getSystemService(ConnectivityManager::class.java).unregisterNetworkCallback(network)
        (application as ChainmailApp).journal.note("Service stopped")
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    companion object {
        fun start(context: Context) {
            try {
                context.startForegroundService(Intent(context, MailService::class.java))
            } catch (e: IllegalStateException) {
                // Android refuses while the app is in the background, unless it may ignore
                // battery limits. The next alarm or opening the app tries again.
                (context.applicationContext as ChainmailApp).journal.note("Service refused")
            }
        }
    }
}

/**
 * Checks now and then even if nothing seems to happen. While the phone sleeps, a dead connection
 * looks just like a quiet one.
 */
class Waker : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val app = context.applicationContext as ChainmailApp
        if (intent.action != null) app.journal.note("Woken by ${intent.action?.substringAfterLast('.')}")
        app.check()
        val signedIn = app.mail.value?.accounts()?.isNotEmpty()
        // If the process has only just started, the app starts the service itself.
        if (signedIn == true) MailService.start(context)
        if (signedIn != false) schedule(context)
    }

    companion object {
        private const val EVERY = 15 * 60_000L

        fun schedule(context: Context) {
            val alarms = context.getSystemService(AlarmManager::class.java)
            val at = SystemClock.elapsedRealtime() + EVERY
            val wake = PendingIntent.getBroadcast(
                context, 0, Intent(context, Waker::class.java), PendingIntent.FLAG_IMMUTABLE,
            )
            val type = AlarmManager.ELAPSED_REALTIME_WAKEUP
            if (alarms.canScheduleExactAlarms()) {
                alarms.setExactAndAllowWhileIdle(type, at, wake)
            } else {
                alarms.setAndAllowWhileIdle(type, at, wake)
            }
        }
    }
}
