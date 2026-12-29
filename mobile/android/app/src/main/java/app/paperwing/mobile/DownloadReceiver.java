package app.paperwing.mobile;

import android.app.DownloadManager;
import android.app.job.JobInfo;
import android.app.job.JobScheduler;
import android.app.job.JobWorkItem;
import android.content.BroadcastReceiver;
import android.content.ComponentName;
import android.content.Context;
import android.content.Intent;

/** DownloadProvider can be a distinct UID. Treat the broadcast as an untrusted wake-up. */
public final class DownloadReceiver extends BroadcastReceiver {
    private static final int JOB = 1001;

    @Override public void onReceive(Context context, Intent intent) {
        if (!DownloadManager.ACTION_DOWNLOAD_COMPLETE.equals(intent.getAction())) return;
        long id;
        try {
            id = intent.getLongExtra(DownloadManager.EXTRA_DOWNLOAD_ID, -1);
        } catch (RuntimeException malformed) {
            return;
        }
        if (id <= 0) return;
        Context app = context.getApplicationContext();
        PendingResult handle = goAsync();
        Downloads.WORKER.execute(() -> {
            try {
                Downloads downloads = Downloads.get(app);
                if (!downloads.awaiting(id)) return;
                try {
                    JobInfo job = new JobInfo.Builder(JOB, new ComponentName(app, PublishJob.class))
                            .setOverrideDeadline(0).build();
                    JobWorkItem request = new JobWorkItem(
                            new Intent().putExtra(DownloadManager.EXTRA_DOWNLOAD_ID, id));
                    app.getSystemService(JobScheduler.class).enqueue(job, request);
                } catch (RuntimeException schedulerUnavailable) {
                    // The immediate refresh below and the next app launch can still publish.
                }
                downloads.refresh(false);
            } catch (RuntimeException providerUnavailable) {
                // Foreground refresh rechecks durable state.
            } finally {
                handle.finish();
            }
        });
    }
}
