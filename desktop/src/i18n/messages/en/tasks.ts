import type { zhTasks } from "../zh-CN/tasks";

export const enTasks = {
  "task.close": "Close",
  "task.cancel": "Cancel",
  "task.retry": "Retry",
  "task.delete": "Delete",
  "task.attempts": "Attempt {attempts}/{maxAttempts}",

  "task.center.title": "Task Center",
  "task.center.summaryRunning.one": "{count} task running in the background",
  "task.center.summaryRunning.other": "{count} tasks running in the background",
  "task.center.summaryQueued.one": "{count} item queued for processing",
  "task.center.summaryQueued.other": "{count} items queued for processing",
  "task.center.summaryIdle": "All background tasks are complete",
  "task.center.refreshTitle": "Refresh task list now",
  "task.center.refresh": "Refresh",
  "task.center.clearTitle": "Clear all background task records",
  "task.center.clear": "Clear",
  "task.center.closeAriaLabel": "Close Task Center",
  "task.center.loading": "Loading tasks…",
  "task.center.emptyActive":
    "No active tasks right now. Drop files to see parsing progress here.",
  "task.center.emptyFailed": "No failed or cancelled tasks.",
  "task.center.emptyAll": "No background tasks yet.",
  "task.center.footerPersisted":
    "Tasks are persisted by the local core and kept when closing the window",
  "task.center.footerAutoRefresh": "Auto-refreshes while file parsing is active",
  "task.center.footerGrouped":
    "Parsing, embedding, and pipeline tasks for the same item are grouped into one card; counts above are per task.",

  "task.counts.ariaLabel": "Task counts (by task)",
  "task.counts.title":
    "Status counts per task; parsing, embedding, and pipeline tasks for the same item are grouped into one card",
  "task.counts.queued": "Queued",
  "task.counts.retryWait": "Retry wait",

  "task.filter.ariaLabel": "Filter tasks",
  "task.filter.all": "All",
  "task.filter.activeTitle":
    "Number of running tasks; see above for queued and retry wait",

  "task.clearDialog.title": "Clear all tasks?",
  "task.clearDialog.description":
    "This removes all task records and execution logs from Task Center. Saved items, files, and persistent memory will not be affected.",
  "task.clearDialog.activeWarning.one":
    "{count} task is still queued or running. Clearing will remove its queue record and abort unfinished processing.",
  "task.clearDialog.activeWarning.other":
    "{count} tasks are still queued or running. Clearing will remove their queue records and abort unfinished processing.",
  "task.clearDialog.clearing": "Clearing…",
  "task.clearDialog.confirm": "Confirm clear",

  "task.group.typesAriaLabel": "Task types",
  "task.group.progressAriaLabel": "Task progress",
  "task.group.jobCount.one": "{count} task",
  "task.group.jobCount.other": "{count} tasks",
  "task.group.updatedAt": "Updated {time}",
  "task.group.moreFailed":
    "{count} failed tasks in total; open Details to view all",
  "task.group.confirmDeleteMany": "Delete these {count} tasks?",
  "task.group.confirmDeleteOne": "Delete this task?",
  "task.group.deleting": "Deleting…",
  "task.group.confirmDelete": "Confirm delete",
  "task.group.viewItem": "View item",
  "task.group.details": "Details",
  "task.group.cancelTitle.one": "Cancel {count} active task for this item",
  "task.group.cancelTitle.other": "Cancel {count} active tasks for this item",
  "task.group.deleteTitleMany": "Delete {count} task records for this item",
  "task.group.deleteTitleOne": "Delete this task record",

  "task.modal.title": "Task details · {title}",
  "task.modal.subtitle.one":
    "{count} task. Select one on the left to view its stages and logs.",
  "task.modal.subtitle.other":
    "{count} tasks. Select one on the left to view its stages and logs.",
  "task.modal.closeAriaLabel": "Close task details",
  "task.modal.jobsNavAriaLabel": "All tasks for this item",

  "task.details.loading": "Loading task details…",
  "task.details.loadFailed": "Unable to load task details.",
  "task.details.retryLoad": "Retry",
  "task.details.heading": "Task details",
  "task.details.jobType": "Task type",
  "task.details.jobId": "Task ID",
  "task.details.attemptsLabel": "Attempts",
  "task.details.updatedAt": "Updated",
  "task.details.inputRevision": "Input revision",
  "task.details.jobFailedFallback": "Task failed with no further details.",

  "task.pipeline.ariaLabel": "Pipeline run details",
  "task.pipeline.heading": "Pipeline run",
  "task.pipeline.status": "Run status",
  "task.pipeline.currentStage": "Current stage",
  "task.pipeline.startedAt": "Started at",
  "task.pipeline.pendingStart": "Not started",
  "task.pipeline.failedFallback": "Pipeline failed with no further details.",
  "task.pipeline.noStages": "No stage records yet.",
  "task.pipeline.globalLogsHeading": "Global logs",
  "task.pipeline.noGlobalLogs": "No global logs.",
  "task.pipeline.notStarted":
    "Pipeline job has not started yet. Stage records will appear once it begins.",
  "task.pipeline.runningNoRecords":
    "Pipeline job is running. Stage records will appear once it finishes.",
  "task.pipeline.notPipeline":
    "This is not a pipeline job and has no stage records.",

  "task.stage.unnamed": "Unnamed stage",
  "task.stage.heading": "Stage {ordinal} · {name}",
  "task.stage.attempt": "Attempt {attempt}",
  "task.stage.status": "Status",
  "task.stage.decision": "Decision",
  "task.stage.duration": "Duration",
  "task.stage.startedAt": "Started",
  "task.stage.finishedAt": "Finished",
  "task.stage.failedFallback": "Stage failed with no further details.",
  "task.stage.resultJson": "Result JSON",
  "task.stage.noResult": "No structured result.",
  "task.stage.logsHeading": "Stage logs",
  "task.stage.noLogs": "No logs for this stage.",

  "task.log.emptyMessage": "(No message)",

  "task.narratives.heading": "Narratives",
  "task.narratives.headingWithCount": "Narratives ({count})",
  "task.narratives.noItem":
    "This task does not belong to an item and has no narratives.",
  "task.narratives.loading": "Loading narratives for this item…",
  "task.narratives.loadFailed": "Unable to load narratives for this item.",
  "task.narratives.empty":
    "No narratives for this item yet. Allow cloud processing, configure a working pipeline model, and re-run the pipeline.",
  "task.narratives.itemCount.one": "{count} item",
  "task.narratives.itemCount.other": "{count} items",

  "hook.updater.loadFailed": "Unable to read app update status.",
  "hook.updater.checkFailed":
    "Failed to check for updates. Please try again later.",
  "hook.updater.saveFailed": "Failed to save update settings.",
  "hook.updater.channelFailed": "Failed to switch update channel.",
  "hook.updater.downloadFailed": "Failed to start update download.",
  "hook.updater.cancelDownloadFailed": "Failed to cancel download.",
  "hook.updater.installFailed": "Failed to launch update installer.",
  "hook.updater.openReleaseFailed": "Unable to open the GitHub Release page.",

  "hook.probe.successWithReply": "Connected: {reply}",
  "hook.probe.success": "Connected. The model responded.",
  "hook.probe.failed": "Connection test failed.",

  "hook.embedding.loadFailed": "Unable to load vector search settings.",
  "hook.embedding.savedNotice":
    "Settings saved. Rebuild the vector index if its status is not ready.",
  "hook.embedding.saveFailed": "Failed to save vector settings.",
  "hook.embedding.downloadedNotice":
    "Downloaded {modelId}. Rebuild the vector index after enabling it.",
  "hook.embedding.downloadCancelledNotice":
    "Download cancelled. Downloaded files are kept.",
  "hook.embedding.downloadFailed": "Failed to download embedding model.",
  "hook.embedding.noActiveDownload": "No model download is currently active.",
  "hook.embedding.cancelDownloadFailed": "Failed to cancel download.",
  "hook.embedding.deletedNotice": "Deleted model {modelId}.",
  "hook.embedding.deleteFailed": "Failed to delete embedding model.",
  "hook.embedding.verifyPassed": "Model {modelId} verified.",
  "hook.embedding.verifyFailedNotice":
    "Model {modelId} verification failed: files do not match the install record. Consider re-downloading.",
  "hook.embedding.verifyFailed": "Failed to verify embedding model.",
  "hook.embedding.rebuiltNotice": "Vector index rebuilt.",
  "hook.embedding.rebuildFailed": "Failed to rebuild vector index.",

  "hook.fileDrop.capturing": "Adding files or folders…",
  "hook.fileDrop.capturingTitle": "Adding",
  "hook.fileDrop.unavailable": "File drag-and-drop is currently unavailable.",

  "hook.itemContext.relationsLoadFailed": "Unable to load related items.",
  "hook.itemContext.narrativesLoadFailed": "Unable to load item narratives.",

  "hook.reanalyze.active": "Analysis in progress",
  "hook.reanalyze.queued": "Queued for analysis",
  "hook.reanalyze.failed": "Failed to reanalyze. Please try again later.",

  "hook.jobs.loadFailed": "Unable to load background tasks.",
  "hook.jobs.retryFailed": "Failed to retry task.",
  "hook.jobs.cancelFailed": "Failed to cancel task.",
  "hook.jobs.deleteFailed": "Failed to delete task.",
  "hook.jobs.clearFailed": "Failed to clear tasks.",

  "hook.library.searchHitLabel": "Search hit",
  "hook.library.listLoadFailed":
    "Unable to load Library. Please try again later.",
  "hook.library.itemNotFound": "Item does not exist or has been removed.",
  "hook.library.detailLoadFailed": "Unable to load item details.",
  "hook.library.categoriesLoadFailed":
    "Unable to load categories. Please try again later.",
  "hook.library.narrativesLoadFailed":
    "Unable to load narratives. Please try again later.",

  "hook.modelDiscovery.fetchFailed": "Failed to fetch model list.",

  "hook.omni.descriptionRequired": "Please enter a description for search.",
  "hook.omni.secretRequired": "Please enter a password.",
  "hook.omni.secretCaptureFailed":
    "Failed to save password. Please try again later.",
  "hook.omni.contentRequired": "Please enter content to save.",

  "hook.parsing.loadFailed": "Unable to load OCR/ASR settings.",
  "hook.parsing.saveFailed": "Failed to save OCR/ASR settings.",

  "hook.pipeline.loadFailed": "Unable to load Pipeline settings.",
  "hook.pipeline.modelLoadFailed": "Unable to load Pipeline model settings.",
  "hook.pipeline.saveFailed": "Failed to save Pipeline settings.",
  "hook.pipeline.modelSaveFailed": "Failed to save Pipeline model.",

  "hook.provider.savedNotice":
    "Model provider settings saved. Keys are never included in read responses.",
  "hook.provider.saveDraftsFailed": "Failed to save model settings.",
  "hook.provider.storageLoadFailed":
    "Unable to load model and data directory settings.",
  "hook.provider.saveProvidersFailed": "Failed to save model provider settings.",
  "hook.provider.saveKeyFailed": "Failed to save API key.",
  "hook.provider.saveStorageFailed": "Failed to save data directory.",

  "hook.searchHistory.loadFailed": "Unable to load search history.",
  "hook.searchHistory.pinFailed": "Failed to update pin status.",
  "hook.searchHistory.deleteFailed": "Failed to delete search history.",
  "hook.searchHistory.clearFailed": "Failed to clear search history.",

  "hook.search.liveFailed": "Local search failed. Please try again later.",
  "hook.search.historySessionUnavailable":
    "Past Agent session is no longer available. Local search results have been restored.",
  "hook.search.quickSearchSessionUnavailable":
    "Quick Search session is no longer available. Local search results have been restored.",

  "hook.watch.loadFailed": "Unable to load external watch settings.",
  "hook.watch.savedNotice":
    "External watch and power settings saved and applied immediately.",
  "hook.watch.saveFailed": "Failed to save external watch settings.",
  "hook.watch.reconcileChecked.one": "Checked {count} watched target",
  "hook.watch.reconcileChecked.other": "Checked {count} watched targets",
  "hook.watch.fileCount.one": "{count} file",
  "hook.watch.fileCount.other": "{count} files",
  "hook.watch.folderCount.one": "{count} folder",
  "hook.watch.folderCount.other": "{count} folders",
  "hook.watch.reconcileEnqueued": "queued {files} / {folders} for reanalysis",
  "hook.watch.reconcileUnchanged": "{count} skipped (unchanged)",
  "hook.watch.reconcileMissing.one": "{count} missing path",
  "hook.watch.reconcileMissing.other": "{count} missing paths",
  "hook.watch.reconcileCloudSkipped.one": "{count} cloud placeholder skipped",
  "hook.watch.reconcileCloudSkipped.other": "{count} cloud placeholders skipped",
  "hook.watch.reconcileSeparator": ", ",
  "hook.watch.reconcileSummary": "{details}.",
  "hook.watch.reconcileFailed": "Failed to check for external changes.",

  "hook.whisper.loadFailed": "Unable to load whisper model status.",
  "hook.whisper.actionFailed": "Model operation failed.",
  "hook.whisper.downloadedNotice": "Model downloaded, verified, and enabled.",
  "hook.whisper.cancelRequestedNotice":
    "Cancellation requested. Downloaded data is kept for resuming.",
  "hook.whisper.noActiveDownload":
    "No model download is currently in progress.",
  "hook.whisper.cancelFailed": "Unable to cancel model download.",
  "hook.whisper.importedNotice":
    "Model imported to the managed directory and enabled.",
  "hook.whisper.pathEnabledNotice": "Model file verified and enabled.",
} as const satisfies Record<keyof typeof zhTasks, string>;
