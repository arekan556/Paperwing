package app.paperwing.mobile;

import android.app.DownloadManager;
import android.app.job.JobParameters;
import android.app.job.JobService;
import android.app.job.JobWorkItem;
import android.os.Handler;
import android.os.Looper;

/** Keep the process eligible to finish a large local copy while the UI is closed. */
public final class PublishJob extends JobService {
    private final Handler main = new Handler(Looper.getMainLooper());
    private JobParameters active;

    @Override public boolean onStartJob(JobParameters params) {
        active = params;
        next(params);
        return true;
    }

    private void next(JobParameters params) {
        JobWorkItem item = params.dequeueWork();
        if (item == null) {
            // dequeueWork automatically finishes a drained work queue.
            active = null;
            return;
        }
        long id = item.getIntent().getLongExtra(DownloadManager.EXTRA_DOWNLOAD_ID, -1);
        Downloads.WORKER.execute(() -> {
            try {
                Downloads.get(this).onCompleted(id, () -> main.post(() -> {
                    if (active != params) return;
                    try {
                        params.completeWork(item);
                        next(params);
                    } catch (IllegalArgumentException | IllegalStateException stopped) {
                        // The scheduler can revoke a work item while the callback
                        // is in the main queue. A redelivery rechecks SQLite.
                        active = null;
                    }
                }));
            } catch (RuntimeException failure) {
                main.post(() -> {
                    if (active != params) return;
                    active = null;
                    jobFinished(params, true);
                });
            }
        });
    }

    @Override public boolean onStopJob(JobParameters params) {
        active = null;
        return true;
    }
}
