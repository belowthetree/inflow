# Regenerates `speech_zh.wav` (the 10-second Chinese sample used by the S4 spike).
#
# S4 needs an audio fixture whose transcript is known, so the real-transcription
# test can assert non-empty text without shipping a copyrighted recording.
# Generation is local only: System.Speech + the built-in zh-CN voice
# (Microsoft Huihui Desktop). No network access, no model download.
#
#   pwsh -NoProfile -File spikes/s4-whisper-cli/fixtures/make_speech.ps1
#
# Fallback when no zh-CN voice is installed (see README):
#   ffmpeg -f lavfi -i anullsrc=r=16000:cl=mono -t 10 -c:a pcm_s16le speech_zh.wav

param(
    [string]$OutputPath = (Join-Path $PSScriptRoot "speech_zh.wav")
)

$ErrorActionPreference = "Stop"
Add-Type -AssemblyName System.Speech

$synthesizer = New-Object System.Speech.Synthesis.SpeechSynthesizer
try {
    $voice = $synthesizer.GetInstalledVoices() |
        Where-Object { $_.Enabled -and $_.VoiceInfo.Culture.Name -eq "zh-CN" } |
        Select-Object -First 1
    if ($null -eq $voice) {
        throw "no zh-CN voice installed; fall back to the ffmpeg silent WAV command in README.md"
    }
    $synthesizer.SelectVoice($voice.VoiceInfo.Name)
    $synthesizer.Rate = 0
    $synthesizer.SetOutputToWaveFile($OutputPath)
    # One repetition of the long sentence is ~9 s at the default rate; the short
    # tail brings the fixture to ~10 s without exceeding the spike's budget.
    $synthesizer.Speak("这是一段用于验证语音转写功能的中文测试音频。请确认转写结果中包含这句话。")
    $synthesizer.Speak("测试结束。")
}
finally {
    $synthesizer.Dispose()
}

$info = Get-Item $OutputPath
Write-Host ("wrote {0} ({1} bytes)" -f $info.FullName, $info.Length)
