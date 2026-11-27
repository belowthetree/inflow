"""Pluggable speech-to-text adapters for audio and video captures.

There is no bundled ASR model.  The adapter checks, in order:

1. ``faster-whisper`` (if the Python package is installed),
2. the OpenAI ``whisper`` CLI,
3. the ``whisper-cli`` binary from whisper.cpp plus ``INFOWORLD_WHISPER_MODEL``.

A missing engine becomes a stable non-retryable ``transcription_unavailable``
job error with an installation hint; original media is always retained.
External engines need a filesystem path, so the media parser briefly writes the
captured bytes to a private temp file and always deletes it.
"""

from __future__ import annotations

import importlib.util
import os
import shutil
import subprocess
import tempfile
from dataclasses import dataclass
from pathlib import Path
from .errors import (
    ParserDependencyError,
    ParserExecutionError,
    ParserInputError,
)

__all__ = [
    "FasterWhisperTranscriber",
    "NullTranscriber",
    "Transcriber",
    "WhisperCliTranscriber",
    "default_transcriber",
]

DEFAULT_LANGUAGE = "zh"
DEFAULT_TIMEOUT_SECONDS = 1800
_CREATE_NO_WINDOW = 0x08000000


class TranscriptionUnavailableError(ParserDependencyError):
    """No ASR engine is configured or installed."""

    default_code = "transcription_unavailable"


class TranscriptionExecutionError(ParserExecutionError):
    """The ASR engine failed while transcribing media."""

    default_code = "asr_failed"


class TranscriptionNoTextError(ParserInputError):
    """The ASR engine produced no speech text."""

    default_code = "asr_no_text"


class Transcriber:
    name = "none"

    def available(self) -> bool:
        return False

    def transcribe(self, media_path: Path, *, language: str | None = None) -> str:
        raise TranscriptionUnavailableError(
            "speech transcription is not available",
            details={"engine": self.name},
        )


class NullTranscriber(Transcriber):
    name = "null"


@dataclass(frozen=True, slots=True)
class FasterWhisperTranscriber(Transcriber):
    """Use the optional ``faster-whisper`` package entirely on this machine."""

    model_name: str = "base"
    device: str = "cpu"
    compute_type: str = "int8"
    language: str = ""
    name: str = "faster-whisper"

    def available(self) -> bool:
        return importlib.util.find_spec("faster_whisper") is not None

    def transcribe(self, media_path: Path, *, language: str | None = None) -> str:
        try:
            from faster_whisper import WhisperModel
        except ImportError as exc:
            raise TranscriptionUnavailableError(
                "transcription requires the faster-whisper package",
                details={"engine": self.name},
            ) from exc
        try:
            model = WhisperModel(
                self.model_name,
                device=self.device,
                compute_type=self.compute_type,
            )
            segments, _info = model.transcribe(
                str(media_path),
                language=language or self.language or None,
                vad_filter=True,
            )
            text = " ".join(
                segment.text.strip()
                for segment in segments
                if segment.text and segment.text.strip()
            ).strip()
        except Exception as exc:  # noqa: BLE001 - model/runtime boundary
            raise TranscriptionExecutionError(
                "speech transcription failed",
                details={
                    "engine": self.name,
                    "exception_type": type(exc).__name__,
                },
            ) from exc
        if not text:
            raise TranscriptionNoTextError(
                "no speech was recognised in the media",
                details={"engine": self.name},
            )
        return text


@dataclass(frozen=True, slots=True)
class WhisperCliTranscriber(Transcriber):
    """Invoke an installed ``whisper`` or ``whisper-cli`` executable."""

    kind: str = "auto"  # "auto" | "openai" | "whisper_cpp"
    command: tuple[str, ...] | None = None
    model: str = ""
    language: str = DEFAULT_LANGUAGE
    timeout_seconds: int = DEFAULT_TIMEOUT_SECONDS

    @property
    def name(self) -> str:
        return "whisper-cli" if self._resolved_kind() == "whisper_cpp" else "whisper"

    def _resolved_kind(self) -> str:
        if self.kind in {"openai", "whisper_cpp"}:
            return self.kind
        if self.command is not None:
            return "openai"
        if shutil.which("whisper"):
            return "openai"
        if shutil.which("whisper-cli"):
            return "whisper_cpp"
        return "openai"

    def _executable(self) -> str | None:
        if self.command:
            return self.command[0]
        if self._resolved_kind() == "whisper_cpp":
            return shutil.which("whisper-cli")
        return shutil.which("whisper")

    def _command_prefix(self) -> list[str]:
        if self.command:
            return list(self.command)
        executable = self._executable()
        return [executable] if executable else []

    def available(self) -> bool:
        executable = self._executable()
        if executable is None:
            return False
        if not (Path(executable).is_file() or shutil.which(executable)):
            return False
        if self._resolved_kind() == "whisper_cpp" and not self.model:
            return False
        return True

    def transcribe(self, media_path: Path, *, language: str | None = None) -> str:
        if not self.available():
            raise TranscriptionUnavailableError(
                "speech transcription needs whisper or whisper-cli",
                details={
                    "engine": self.name,
                    "hint": "pip install faster-whisper, or install whisper.cpp "
                    "and set INFOWORLD_WHISPER_MODEL",
                },
            )
        language_code = language or self.language or DEFAULT_LANGUAGE
        with tempfile.TemporaryDirectory(prefix="infoworld-asr-") as directory:
            workdir = Path(directory)
            output_base = workdir / "transcript"
            if self._resolved_kind() == "whisper_cpp":
                argv = [
                    *self._command_prefix(),
                    "-f",
                    str(media_path),
                    "-otxt",
                    "-of",
                    str(output_base),
                    "-l",
                    language_code,
                ]
                if self.model:
                    argv.extend(["-m", self.model])
                output_path = Path(f"{output_base}.txt")
            else:
                argv = [
                    *self._command_prefix(),
                    str(media_path),
                    "--output_format",
                    "txt",
                    "--output_dir",
                    str(workdir),
                    "--language",
                    language_code,
                    "--fp16",
                    "False",
                ]
                if self.model:
                    argv.extend(["--model", self.model])
                output_path = workdir / f"{media_path.stem}.txt"
            try:
                completed = subprocess.run(
                    argv,
                    capture_output=True,
                    timeout=self.timeout_seconds,
                    check=False,
                    creationflags=(
                        _CREATE_NO_WINDOW if os.name == "nt" else 0
                    ),
                )
            except subprocess.TimeoutExpired as exc:
                raise TranscriptionExecutionError(
                    "speech transcription timed out",
                    details={"engine": self.name},
                ) from exc
            except OSError as exc:
                raise TranscriptionUnavailableError(
                    "speech transcription command could not be started",
                    details={"engine": self.name},
                ) from exc
            if completed.returncode != 0:
                raise TranscriptionExecutionError(
                    "speech transcription command failed",
                    details={
                        "engine": self.name,
                        "returncode": completed.returncode,
                        "stderr": _short_stderr(completed.stderr),
                    },
                )
            try:
                text = _clean_text(output_path.read_text(encoding="utf-8"))
            except (OSError, UnicodeDecodeError) as exc:
                raise TranscriptionExecutionError(
                    "speech transcription produced no readable output file",
                    details={"engine": self.name},
                ) from exc
        if not text:
            raise TranscriptionNoTextError(
                "no speech was recognised in the media",
                details={"engine": self.name},
            )
        return text


def default_transcriber() -> Transcriber:
    """Return the best configured engine, or an unavailable placeholder."""

    if importlib.util.find_spec("faster_whisper") is not None:
        return FasterWhisperTranscriber(
            language=os.environ.get("INFOWORLD_ASR_LANGUAGE", "").strip()
            or DEFAULT_LANGUAGE
        )
    model = os.environ.get("INFOWORLD_WHISPER_MODEL", "").strip()
    if shutil.which("whisper") or (shutil.which("whisper-cli") and model):
        return WhisperCliTranscriber(
            kind="auto",
            model=model,
            language=os.environ.get("INFOWORLD_ASR_LANGUAGE", "").strip()
            or DEFAULT_LANGUAGE,
        )
    return NullTranscriber()


def _clean_text(value: str) -> str:
    lines = [line.strip() for line in value.replace("\r\n", "\n").split("\n")]
    return "\n".join(line for line in lines if line).strip()


def _short_stderr(value: bytes) -> str:
    text = value.decode("utf-8", errors="replace").strip()
    return " ".join(text.split())[:300]
