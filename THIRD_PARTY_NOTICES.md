# Third-party notices

## MyKVM source and adaptations

Reference: https://github.com/XxMinor/mykvm/tree/20e00a87615f049291b8821aafbedd7fe67e6e25

M2 adapts identity creation and TLS signature verification from src-tauri/src/quic_transport.rs, and UDP discovery source addressing from src-tauri/src/lib.rs. M3 also adapts desktop event capture, virtual-key mapping, and screen-edge projection from src-tauri/src/input.rs, native Windows hooks from src-tauri/src/windows_keyboard_capture.rs, and SendInput techniques from src-tauri/src/windows_input.rs. The code is adapted for independent configuration, enrollment, and runtime.

MIT License

Copyright (c) 2026 mykvm contributors

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
