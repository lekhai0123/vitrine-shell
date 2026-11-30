# Optimization log

Chỉ ghi thay đổi có số đo trước và sau, cùng máy. "Busy" = đo khi CPU bận 100% bởi tiến trình khác.

| Thành phần | Nguyên nhân gốc | Trước | Sau | Điều kiện |
|---|---|---|---|---|
| Glass | Present của cửa sổ exclude vẫn tạo dirty rect, capture tự kích hoạt lại | 195 render / 6 s trên nền tĩnh | 2 | Busy |
| Glass | `Present(1)` không chặn trên swap chain composition | 0,35 ms/khung (không giới hạn) | 16,65 ms (`DwmFlush`) | Busy |
| Capture | Lần thức không liên quan không bị giới hạn nhịp | ~60 wake/s | ~21 wake/s (cap 30 fps) | Busy |
| Search, typo, 1 triệu tên | Cấp phát mỗi ứng viên; cho phép typo cả trong số | 987 ms | 4,4 ms | Rảnh |
| Search, AND không khớp, 1 triệu tên | Rơi vào nhánh typo với token số | 1.572 ms | 5,1 ms | Rảnh |
| Search, khớp mọi dòng, 1 triệu tên | Quét tuần tự | 128 ms | 39 ms (4 luồng, chỉ khi ≥ 100.000 dòng) | Rảnh |
| Search, độ chính xác của so sánh | Index custom chỉ 10.000 tên so với catalog 440.000 | không công bằng | độn tới cùng quy mô | Rảnh |
| Dock, nhịp khung khi phóng to | Làm mới nền chen giữa animation; số đo lẫn cả lần vẽ do nền đổi | 22,5 ms | 16,6 ms (P95 26, P99 48) | Rảnh |
| Dock, nhịp khung chỉ rê chuột | Đổi kích thước swap chain khi con trỏ vào; nay cửa sổ cố định, chỉ đổi window region | không đo riêng | P99 18,3 ms (Performance), 19,5 ms (Balanced), 0/1292 khung trên 25 ms | Rảnh |
| Dock, nhịp khung trong benchmark đổi cửa sổ | Như trên | P99 48,1 ms (n=131) | P99 42,5 ms (n=96): không kết luận | Rảnh |
| Dock, tách cửa sổ nhận chuột | Đo lại bài rê chuột | P99 18,3 / 19,5 ms | P99 18,3 ms (Performance, n=645), 33,3 ms (Balanced, n=623, 19 khung trên 25 ms): Balanced kém hơn, chưa rõ do thay đổi hay do nền đang chạy | Máy đang dùng |
| Kính live, nhịp cập nhật nền khi nội dung chuyển động | Nghỉ trọn chu kỳ rồi mới chờ khung kế tiếp, mất thêm một lần quét | 21 lần/s (cap 30) | 60 lần/s, khoảng cách P50 16,6 ms | Màn 60 Hz, `examples/live` |
| Kính live, trễ so với nội dung đã hiện | Như trên | P50 18 ms | P50 2,4, P95 3,6 ms | Như trên |
| Dock, nền tĩnh | Chép và chờ GPU cả khi thay đổi ở chỗ khác | 6–7% một lõi (sau khi lên 60 Hz) | 0,4–0,8% một lõi | Như trên |
| Dock, nội dung cuộn bên dưới | Vẽ lại 60 lần/s | 20% một lõi ở nhịp cũ | 21–24% một lõi | Như trên |
| Dock Balanced, rê chuột | Capture tranh với animation | P99 39–50 ms, 13–48 khung > 25 ms (bản trung gian) | P99 27–32 ms, 6–17/627 khung > 25 ms | Performance: 18,5 ms, 0 khung |
| Menu Bar, RAM (private WS) | Giữ texture hình nền chỉ để làm nền kính | 21–22 MiB | 14,4 MiB (panel đã đóng hoặc chưa mở) | Một lần đo |

Ghi chú: ở hai dòng typo và AND, quy tắc khớp cũng đổi (token chứa chữ số phải khớp chính xác), nên không chỉ là tối ưu mã.

## Panel flash on reopening

After a DirectComposition opacity animation, setting the same constant (0) as before the animation did nothing, so a
parked panel came back fully opaque until the fade began (as long as the wait for a live background takes).
`examples/fade.rs` now keeps the window on screen for 120 ms before the fade: 5 of 6 openings flashed before, 0 of 6 after.
Closing no longer hands the focus back while another window is taking it, and switching between panels keeps it.

## Hidden dock, hover, menu bar memory (2026-11-30, GTX 1080 Ti, 1080p60, machine idle, live glass Ultra)

| Case | Before | After |
|---|---|---|
| Dock hidden, text moving behind it, 12 s | 17.2% of one core | 0.13% |
| Dock shown, same motion | 18.8% | 19.0% (unchanged, the glass really redraws) |
| Hover with motion behind, balanced, P95 / P99 (n≈620, two runs each) | 19.2, 19.0 / 20.3, 19.7 ms | 18.0, 18.1 / 18.9, 19.2 ms |
| Hover with motion behind, ultra, P95 / P99, frames over 25 ms | 19.2, 19.0 / 20.2, 20.8 ms, 3 | 18.1, 18.0 / 19.3, 18.9 ms, 0 |

Causes: the capture only paused for full-screen apps; the glass comparison and the luminance readback waited for the GPU on the
UI thread during animations. The 27–32 ms hover P99 noted earlier did not reproduce with either build.
Menu bar after 550 openings of Control Center: 54–57 threads, 678–689 handles, commit 158.4 → 160.6 MiB, of that 0.3 MiB in the
last 200. No leak found; the first opening loads the graphics device (14 → 26 MiB). Search, 50 openings: stable.

## Counting folder sizes (2026-11-30)

| Case | 1 walker | 8 walkers |
|---|---|---|
| SSD, 8,455 files, cached | 128–159 ms | 37–45 ms |
| HDD, 218,625 files, cached by Windows | 1,612 ms | 337 ms |
| HDD, same folder, first time (partly cached) | not measured | 22,755 ms |

The first count of a big folder on a hard disk is limited by the disk. Results of folders with 2,000 items or more are remembered
(`sizes.json`) and shown as "≈" while counting again.
