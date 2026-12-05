<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/banner-dark.svg">
    <source media="(prefers-color-scheme: light)" srcset="docs/assets/banner-light.svg">
    <img alt="Vitrine: giao diện kiểu macOS cho Windows, viết hoàn toàn bằng Rust" src="docs/assets/banner-dark.svg" width="100%">
  </picture>
</p>

<p align="center">
  <b>Dock · Thanh menu · Control Center · Tìm kiếm kiểu Spotlight · Quản lý tệp kiểu Finder · Launchpad · Tổng quan cửa sổ</b><br>
  Hiệu ứng kính lỏng thời gian thực, vẽ trực tiếp bằng Direct3D 11, Direct2D và DirectComposition.
</p>

<p align="center">
  <img alt="Rust 2024" src="https://img.shields.io/badge/Rust-2024-000000?logo=rust&logoColor=white">
  <img alt="Windows 10" src="https://img.shields.io/badge/Windows-10%20LTSC%202021-0078D4?logo=windows&logoColor=white">
  <img alt="Giấy phép: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue">
  <img alt="Không Electron, không WebView" src="https://img.shields.io/badge/UI-no%20Electron%20%C2%B7%20no%20WebView-success">
  <img alt="Trạng thái: giai đoạn đầu" src="https://img.shields.io/badge/status-early-orange">
</p>

<p align="center">
  <a href="#điểm-nổi-bật">Điểm nổi bật</a> ·
  <a href="#hiệu-năng">Hiệu năng</a> ·
  <a href="#bắt-đầu-nhanh">Bắt đầu nhanh</a> ·
  <a href="#cách-hoạt-động">Cách hoạt động</a> ·
  <a href="#hỏi-đáp">Hỏi đáp</a> ·
  <a href="docs/ARCHITECTURE.md">Kiến trúc</a> ·
  <a href="CHANGELOG.md">Nhật ký thay đổi</a> ·
  <a href="README.md">English</a>
</p>

<p align="center">
  <img src="docs/assets/dock.gif" width="800" alt="Dock trượt lên khi con trỏ chạm đáy màn hình và phóng to icon"><br>
  <sub>Quay trên Windows 10 với giao diện cố định: kính trực tiếp tự ẩn khỏi mọi công cụ quay màn hình.</sub>
</p>

---

**Vitrine là một lớp giao diện chạy song song với Windows chứ không thay thế nó.** Mỗi thành phần là một chương trình Rust nhỏ
chạy native. Không chèn mã vào Explorer, không cần quyền quản trị, và khi thoát thì màn hình trở lại đúng như trước.

> [!NOTE]
> **Phiên bản đầu.** Mới phát triển và thử trên một máy: Windows 10 LTSC 2021 (build 19044), màn hình 1080p 60 Hz, tỉ lệ 100%.
> Một người đóng góp đang dùng trên Windows 11 25H2, màn 4K, tỉ lệ 200%; ngoài ra Windows 11 và nhiều màn hình chưa được thử.

## Điểm nổi bật

<table>
<tr>
<td width="50%" valign="top">

### Nhanh ở chỗ bạn cảm nhận được
Launchpad mở trong **~18 ms**, cửa sổ Tệp mới hiện sau **~32 ms**, tìm tên tệp trên **một triệu** mục trả lời trong **~5 ms**.
Các thành phần khi rảnh dùng **0% CPU**. Mọi con số bên dưới đều do bộ đo có sẵn trong repo này tạo ra.

</td>
<td width="50%" valign="top">

### Kính thật sự "sống"
Làm mờ, khúc xạ, tán sắc và ánh sáng của chính những gì phía sau panel, theo tần số quét màn hình, chỉ tốn khoảng
**0,17 ms GPU cho mỗi khung hình 1080p**. Mặc định là kính trực tiếp; khi chia sẻ màn hình, bật giao diện cố định bằng
một công tắc.

</td>
</tr>
<tr>
<td width="50%" valign="top">

### Chạy cùng, không chiếm quyền
Explorer và giao diện Windows vẫn chạy. Ẩn taskbar là tùy chọn, và một tiến trình canh gác trả taskbar về kể cả khi Dock bị
crash hay bị tắt. **Ctrl+Alt+Shift+Backspace** đóng tất cả.

</td>
<td width="50%" valign="top">

### Chỉ dùng API công khai
Không chèn DLL, không sửa tệp hệ thống, không driver nhân, không hook không tài liệu. Điểm ảnh màn hình dùng cho kính chỉ nằm
trong GPU và bộ nhớ tiến trình: không bao giờ ghi ra đĩa hay gửi đi đâu.

</td>
</tr>
</table>

## Tính năng

| | Thành phần | Chức năng |
|:--:|---|---|
| 🧭 | **Dock** | Phóng to icon, chấm theo từng cửa sổ đang mở, xem trước cửa sổ có nút đóng, stack thư mục, kéo để ghim, thả tệp vào app, Thùng rác, tự ẩn thông minh, tùy chọn thay taskbar Windows |
| 🔲 | **Thanh menu** | Control Center (mạng, micro, giữ màn hình sáng, chế độ tối, độ sáng màn hình, âm lượng từng app bằng con lăn, đang phát, chụp màn hình), lịch, thông số hệ thống, tùy chọn hiện icon khay |
| 🔎 | **Tìm kiếm** | App, tệp, máy tính; chịu lỗi gõ sai, tiếng Việt không dấu, CJK; chỉ mục riêng song song với Windows Search |
| 🗂️ | **Tệp** | Tab, hai khung, so sánh và đồng bộ thư mục, Quick Look, xem dạng cột, nhãn màu, đổi tên hàng loạt có hoàn tác, tổng quan ổ đĩa, cách sắp xếp riêng cho từng thư mục |
| 🚀 | **Launchpad** | Icon đều nhau, kéo để tạo nhóm, app hay dùng lên đầu, gõ để lọc; phím Windows có thể mở nó thay cho Start |
| 🪟 | **Tổng quan** | Mọi cửa sổ với hình thu nhỏ trực tiếp, các cửa sổ của app hiện tại, góc nóng |
| 💎 | **Engine kính** | Làm mờ, khúc xạ, tán sắc, ánh sáng trực tiếp; dự phòng bằng hình nền hoặc màu đặc; tự thích ứng với Remote Desktop và pin |
| ⚙️ | **Cài đặt** | Xem trước chất liệu trực tiếp; mọi thay đổi áp dụng ngay cho mọi thành phần; tiếng Anh, tiếng Việt và tiếng Nga |

## Hiệu năng

<p align="center"><img src="docs/assets/benchmarks.png" width="100%" alt="Vitrine mở thư mục nhanh hơn File Explorer 6,7 lần và tìm tên tệp nhanh hơn Windows Search tới 50 lần"></p>

Trung vị đo trên một máy (Xeon E3-1240 v5, GTX 1080 Ti, 24 GiB, Windows 10 19044, 1080p 60 Hz), profile đầy đủ, mọi suite build
từ cùng một commit. Số của Windows và của Vitrine chỉ được so khi cả hai đo trên cùng build và máy đang rảnh; không loại bỏ số
ngoại lai, cái gì không đo được thì ghi N/A.

| Phép đo | Windows | Vitrine | |
|---|--:|--:|:--:|
| Tệp: mở thư mục 1.000 tệp, tệp đầu tiên hiện ra | 417 ms | **63 ms** (48 ms khi thường trú) | nhanh hơn 6,7× |
| Tệp: mở thư mục 100.000 tệp, liệt kê đủ | 480 ms | **213 ms** | nhanh hơn 2,3× |
| Tìm trong 10.000 tệp: đúng tên | 9,5 ms | **1,0 ms** | nhanh hơn 9,7× |
| Tìm trong 10.000 tệp: tiền tố | 43,8 ms | **1,5 ms** | nhanh hơn 30× |
| Tìm trong 10.000 tệp: chuỗi con | 54,9 ms | **1,1 ms** | nhanh hơn 50× |
| Tìm trong 10.000 tệp: tiếng Việt không dấu | 42,3 ms | **2,5 ms** | nhanh hơn 17× |
| Tìm trong 10.000 tệp: không có kết quả | 3,2 ms | **2,7 ms** | nhanh hơn 1,2× |
| Chuyển cửa sổ từ Dock / taskbar, 10 cửa sổ | 28,0 ms | **23,7 ms** | ngang nhau (chưa đủ ý nghĩa thống kê) |

| Chỉ có ở Vitrine | Trung vị |
|---|--:|
| Launchpad mở (thường trú) · đóng | 17,7 ms · 13,7 ms |
| Bảng tìm kiếm, từ phím tắt đến khung hình | 46 ms |
| Tìm trong một triệu tên, từ phổ biến · tiếng Việt | 4,9 ms · 9,4 ms |
| Kính, thời gian GPU mỗi khung 1080p | 0,17 ms |
| Kính trên nền chuyển động, khoảng cách khung (60 Hz) | 16,66 ms |
| CPU khi rảnh: Dock · Launchpad (ẩn) · Tìm kiếm (ẩn) | 0,04% · 0% · 0% |
| Bộ nhớ riêng khi rảnh: Dock · Launchpad · Tìm kiếm | 17 · 41 · 25 MiB |

```mermaid
xychart-beta
    title "Tìm tên tệp, 10.000 tệp (ms, thấp hơn là tốt hơn)"
    x-axis ["chính xác", "tiền tố", "chuỗi con", "tiếng Việt", "CJK"]
    y-axis "ms" 0 --> 60
    bar [9.5, 43.8, 54.9, 42.3, 42.8]
    bar [1.0, 1.5, 1.1, 2.5, 1.5]
```
<sub>Cột thứ nhất: Windows Search. Cột thứ hai: Vitrine. Windows Search được đo qua tiến trình khác còn Vitrine đo trong chính tiến
trình của nó, và hai bên không có cùng tính năng.</sub>

<details>
<summary><b>Phương pháp và lưu ý</b></summary>

- Độ trễ ước lượng bằng phần mềm (từ tin nhắn hoặc lúc khởi động tiến trình đến khung hình đầu tiên được trình chiếu, lấy mẫu
  khoảng 1 ms); không đo từ lúc bấm đến lúc ánh sáng hiện trên màn hình.
- Cache hệ thống tệp đã ấm; mỗi lần chạy chỉ có một quan sát cho khởi động lạnh.
- Một máy, một driver GPU. Trên driver này, tạo một thiết bị Direct3D 11 mất khoảng 200 ms, vì vậy các thành phần chạy
  thường trú và dùng chung một thiết bị cho mỗi luồng.
- Bộ đo nằm trong [`apps/benchmark`](apps/benchmark): `benchmark baseline`, các suite `custom-*` và `benchmark report` tái
  tạo mọi con số trên máy của bạn.

</details>

## Bắt đầu nhanh

### Cài đặt

Tải từ [Releases](https://github.com/lekhai0123/vitrine-shell/releases/latest):

- **`Vitrine-0.1.2-setup.exe`**: cài riêng cho tài khoản của bạn vào `%LOCALAPPDATA%\Programs\Vitrine`. Không cần quyền quản
  trị; thêm mục trong Start menu và mục gỡ cài đặt trong *Cài đặt › Ứng dụng*. Gỡ đi vẫn giữ lại cài đặt của bạn.
- **`Vitrine-0.1.2-portable.zip`**: giải nén ở đâu cũng được rồi chạy `vitrine.exe`.

> [!IMPORTANT]
> Các tệp chưa được ký số, nên lần chạy đầu Windows SmartScreen sẽ cảnh báo: chọn *More info › Run anyway*.
> Mỗi bản phát hành có kèm mã SHA-256 để đối chiếu bằng `Get-FileHash`.

### Tự build từ mã nguồn

Yêu cầu: Windows 10, [Rust](https://rustup.rs) (edition 2024), Visual Studio 2022 Build Tools kèm Windows SDK.

```powershell
git clone https://github.com/lekhai0123/vitrine-shell
cd vitrine-shell
cargo build --release --workspace
.\target\release\vitrine.exe            # thanh menu, Dock, Tìm kiếm, Launchpad và Tệp
.\target\release\vitrine.exe --quit     # dừng tất cả, trả lại màn hình như cũ
.\target\release\vitrine.exe --safe     # không kính, không chụp nền
.\scripts\package.ps1                   # bộ cài và bản zip trong dist\
```

| Phím tắt | Tác dụng |
|---|---|
| <kbd>Alt</kbd> + <kbd>Space</kbd> | Tìm kiếm (đổi được) |
| <kbd>Win</kbd> | Launchpad, khi bật *Cài đặt › Phím tắt › Phím Windows mở Launchpad* (<kbd>Ctrl</kbd> + <kbd>Esc</kbd> vẫn mở Start) |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>A</kbd> | Launchpad |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>↑</kbd> / <kbd>↓</kbd> | Mọi cửa sổ / cửa sổ của app hiện tại |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>D</kbd> | Hiện màn hình nền |
| <kbd>Ctrl</kbd> + <kbd>Alt</kbd> + <kbd>Shift</kbd> + <kbd>Backspace</kbd> | Thoát khẩn cấp |

Không có gì tự chạy cùng Windows trừ khi bật *Cài đặt › Chung › Chạy cùng Windows*. Cài đặt nằm ở `%LOCALAPPDATA%\Vitrine`.

## Cách hoạt động

```mermaid
flowchart LR
    S["vitrine.exe<br/>giám sát"] --> M["menu-bar.exe<br/>Control Center, icon khay"]
    S --> D["dock.exe<br/>+ canh gác taskbar"]
    S --> Q["search.exe<br/>chỉ mục + engine"]
    S --> L["launchpad.exe<br/>thường trú"]
    S --> F["vitrine-explorer.exe<br/>thường trú"]
    M & D & Q & L & F --> G[["glass-engine<br/>D3D11 · DirectComposition"]]
    G --> C["Desktop Duplication<br/>(nền trực tiếp)"]
    G --> W["Hình nền / màu đặc<br/>(giao diện cố định)"]
```

- **Mỗi thành phần một tiến trình.** Lỗi ở đâu nằm yên ở đó; tiến trình giám sát khởi động lại thành phần bị lỗi, chuyển sang
  chế độ an toàn nếu lỗi lặp lại, và tiến trình canh gác trả lại taskbar của Windows.
- **Engine kính.** Panel tự loại mình khỏi các lần chụp màn hình, đọc phần màn hình phía sau qua Desktop Duplication, rồi làm mờ,
  khúc xạ và ghép trên GPU. Khi cần xuất hiện trong ảnh chụp, nó chuyển sang giao diện cố định.
- **Thường trú và sẵn sàng.** Launchpad và Tệp chờ sẵn ở trạng thái ẩn, nên mở chúng chỉ là hiện một cửa sổ đã vẽ xong.

Chi tiết trong [ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Hỏi đáp

<details>
<summary><b>Nó có thay explorer.exe hay giao diện Windows không?</b></summary>

Không. Nó chạy song song và có thể đóng bất cứ lúc nào. Explorer không bao giờ bị sửa, bị chèn mã hay bị tắt.
</details>

<details>
<summary><b>Có chạy trên Windows 11 không?</b></summary>

Có khởi động và chạy: một người đóng góp dùng Vitrine trên Windows 11 25H2 (build 26200), màn 4K, tỉ lệ 200%, và bản dịch
tiếng Nga được làm trên chính máy đó. Chưa được thử kỹ từng tính năng trên Windows 11, nên rất mong nhận được phản hồi.
</details>

<details>
<summary><b>Vì sao kính trực tiếp không hiện khi quay màn hình hay chia sẻ màn hình?</b></summary>

Để thấy phía sau, panel kính trực tiếp phải tự loại mình khỏi việc chụp, và Windows áp dụng điều đó cho mọi công cụ chụp như
nhau. Win+Shift+S vẫn chụp được (kính giữ khung cuối cho ảnh chụp). Trước khi quay hoặc chia sẻ màn hình, tick
**Hiện khi chia sẻ màn hình** trong menu Vitrine trên menu bar (hoặc *Giao diện cố định* trong Cài đặt): các panel chuyển
sang kính mờ cố định mà mọi công cụ quay đều thấy.
</details>

<details>
<summary><b>Khay hệ thống ở đâu?</b></summary>

Nút khay trên Dock hiện vùng thông báo của chính Windows. Một tùy chọn thử nghiệm còn đưa icon khay lên thanh menu, bằng các
thông điệp có tài liệu mà chương trình gửi cho taskbar.
</details>

<details>
<summary><b>Khác gì các giao diện dùng Electron, Tauri hay WebView?</b></summary>

Mọi điểm ảnh được vẽ bằng Direct3D 11, Direct2D và DirectComposition. Không nạp engine trình duyệt nào, đó là lý do của các con
số bộ nhớ và độ trễ ở trên.
</details>

<details>
<summary><b>Vitrine có dùng mạng không?</b></summary>

Chỉ để cập nhật, và chỉ khi bạn đồng ý lúc nó hỏi lần đầu (đổi trong *Cài đặt › Chung › Cập nhật*). Mỗi ngày một lần nó hỏi
GitHub bản phát hành mới nhất; không gửi gì về bạn hay máy của bạn. Khi có bản mới, nó hỏi trước khi cài, tải bộ cài từ trang
phát hành, đối chiếu với mã SHA-256 GitHub công bố, cài im lặng rồi tự khởi động lại.
</details>

<details>
<summary><b>Có liên quan đến Apple hay Microsoft không?</b></summary>

Không. Không chứa mã, phông chữ, icon hay hình ảnh nào của Apple.
</details>

## Giới hạn đã biết

Chỉ màn hình chính. Ngủ và thức, khóa phiên, đổi màn hình và tỉ lệ 150% mới chỉ được mô phỏng; Remote Desktop và trình đọc màn
hình thật chưa được thử (cây UI Automation, kể cả thanh trượt, đã được kiểm tra bằng script). Kính trực tiếp trên nội dung
chuyển động tốn vài phần trăm một nhân; preset Performance và Dock đang ẩn gần như không tốn gì.

## Đóng góp

Báo lỗi kèm phiên bản Windows, GPU, tỉ lệ màn hình và tần số quét là hữu ích nhất, đặc biệt từ Windows 11 và máy nhiều màn hình:
dùng [mẫu báo lỗi](https://github.com/lekhai0123/vitrine-shell/issues/new/choose). Các issue gắn nhãn
[good first issue](https://github.com/lekhai0123/vitrine-shell/labels/good%20first%20issue) là điểm bắt đầu nhẹ nhàng;
[CONTRIBUTING.md](CONTRIBUTING.md) hướng dẫn build, các bước kiểm tra và nguyên tắc chung.

## Giấy phép

Phát hành theo [Apache License 2.0](LICENSE-APACHE) hoặc [MIT](LICENSE-MIT), tùy bạn chọn. Trừ khi bạn nói khác, mọi đóng góp
bạn chủ động gửi vào dự án đều được cấp phép kép như trên, không kèm điều khoản nào khác.

<sub>macOS, Finder, Spotlight, Launchpad và Mission Control là thương hiệu của Apple Inc. Windows là thương hiệu của Microsoft.
Chúng chỉ được nhắc đến để so sánh.</sub>
