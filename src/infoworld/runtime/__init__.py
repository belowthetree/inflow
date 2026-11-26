"""Resident core runtime: connection discovery, single-instance lock, scheduler."""

__all__ = [
    "CoreService",
    "WorkerScheduler",
]


def __getattr__(name: str):
    # Lazy imports keep importing ``infoworld.runtime.connection`` from the IPC
    # client free of a runtime<->ipc import cycle.
    if name == "CoreService":
        from .core import CoreService

        return CoreService
    if name == "WorkerScheduler":
        from .worker import WorkerScheduler

        return WorkerScheduler
    raise AttributeError(name)
