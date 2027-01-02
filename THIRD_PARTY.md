# Third-party components

The MIT license in the project root covers original QUANT code. Third-party components keep their own licenses and copyright notices.

## Included source

- The modified copy of eframe 0.31.1 is in [vendor/eframe](https://github.com/noqter/QUANT/tree/main/vendor/eframe) with its [MIT notice](https://github.com/noqter/QUANT/blob/main/vendor/eframe/LICENSE-MIT).
- The [NVENC declarations](https://github.com/noqter/QUANT/blob/main/src/native/nvenc_api.rs) follow NVIDIA's nvEncodeAPI.h and carry its permission notice at the top of the file.
- [Cargo.lock](https://github.com/noqter/QUANT/blob/main/Cargo.lock) pins Rust dependencies. Run `cargo metadata --locked --format-version 1` for their declared licenses and upstream repositories.
- The program logos of the PC setup in [ui/apps.json](https://github.com/noqter/QUANT/blob/main/ui/apps.json) come from [Dashboard Icons](https://github.com/homarr-labs/dashboard-icons) (Apache 2.0), [Devicon](https://github.com/devicons/devicon) (MIT) and [Simple Icons 9.0.0](https://github.com/simple-icons/simple-icons/tree/9.0.0) (CC0), some on a new background. The [notices](https://github.com/noqter/QUANT/blob/main/tools/app-icons-LICENSE.txt) are in the tools directory. The logos are trademarks of their owners and only show which program is meant.

On Windows, PDF pages and passwords are changed by [lopdf](https://github.com/J-F-Liu/lopdf) under its [MIT license](https://github.com/noqter/QUANT/blob/main/tools/lopdf-LICENSE.txt). Page numbers and watermarks take their letter shapes from a font of the user's Windows, read with [ttf-parser](https://github.com/harfbuzz/ttf-parser) (MIT or Apache-2.0). No font is shipped or stored in the PDF.

## Runtime components

The Windows package includes license files in the tools directory for FFmpeg, Node.js, yt-dlp, ONNX Runtime, nnnoiseless and lopdf. Copies are in the [source repository](https://github.com/noqter/QUANT/tree/main/tools). The Microsoft Visual C++ runtime, U-2-Net model and other third-party files remain subject to their own terms.

Some features fetch additional components on first use, including [WinDivert](https://github.com/basil00/WinDivert/releases/tag/v2.2.2) and [Spleeter models](https://github.com/k2-fsa/sherpa-onnx/releases/tag/source-separation-models). The upscaler downloads [Video2X 6.4.0](https://github.com/k4yt3x/video2x/releases/tag/6.4.0) (AGPL-3.0, [source code](https://github.com/k4yt3x/video2x/tree/6.4.0)) with its models when the user asks for it. QUANT runs it as a separate program and does not contain it. Phone on the PC downloads [scrcpy 5.2](https://github.com/Genymobile/scrcpy/releases/tag/v5.2) (Apache-2.0, [source code](https://github.com/Genymobile/scrcpy/tree/v5.2)), which comes with adb from the Android platform tools, FFmpeg libraries, SDL and libusb under their own licenses, also only on request and run as separate programs. The assistant downloads the [Whisper small model](https://huggingface.co/ggerganov/whisper.cpp) under the MIT license when the user turns on speech. Review the applicable upstream terms before redistributing these components.

## Native macOS build

The native core includes the first-party Swift app, a PDF writer and a Rust helper built from this tree. The core uses the same [nnnoiseless](tools/nnnoiseless-LICENSE.txt) library as the other desktop builds for optional offline speech cleanup. Its notice is bundled in `Contents/Resources/licenses`. The core can also use compatible tools installed on the user's Mac. The optional [bundle stages](macos/build.sh) copy additional software, notices and provenance into the app. Check `Contents/Resources/licenses` in the actual bundle.

| Optional stage | Contents | Records |
| --- | --- | --- |
| [Phone and online helpers](macos/fetch-tools.sh) | Node.js and yt-dlp | `QUANT-Helper-Sources.txt` and bundled license files |
| [Voice Split](macos/fetch-onnx.sh) | ONNX Runtime for Apple silicon and the int8 Spleeter two-stem models from sherpa-onnx | `QUANT-Voice-Split-Sources.txt`, model notices and ONNX Runtime licenses |
| [Media tools](macos/stage-ffmpeg15.py) | FFmpeg, ffprobe and the required dynamic libraries from pinned Homebrew bottles | `FFmpeg/README.txt`, `FFmpeg/bottles.json` and the staged license files |
| [Local media alternative](macos/stage-ffmpeg.py) | A compatible local Homebrew toolchain with its dependency set | The notices and inventory produced for that specific build |

The expanded macOS recipe is for private local use. The media bundle's notice identifies GPL-enabled components and states that corresponding source is absent. Its recorded download locations and checksums alone do not provide that source. Review each binary, linked library, model, attribution and applicable source obligation before distributing any package. Code signing and notarization are separate release steps. LibreOffice, OBS Studio, microphone loopback devices and optional local voice-conversion servers are external installations.
