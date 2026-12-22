# Lộ trình phát triển tính năng IPTV (Phong cách Viet-SimpleTV)

> Tài liệu theo dõi tiến độ xây dựng trình phát **IPTV** tích hợp trực tiếp vào **Stream Tube Desktop** (`HuynhBioPatch`), tận dụng nhân phát `libmpv`, `GPUI`, `ureq` và `SQLite` có sẵn.
>
> Bạn có thể đánh dấu `[x]` sau mỗi hạng mục hoàn thành hoặc yêu cầu triển khai từng giai đoạn (ví dụ: *"triển khai Giai đoạn 1 trong IPTV_ROADMAP.md"*).

---

## 1. Mục tiêu & Phạm vi

- **Trải nghiệm kiểu Viet-SimpleTV**: Mở nhanh danh sách kênh truyền hình / thể thao / phát thanh từ nguồn M3U/M3U8, chuyển kênh mượt bằng chuột hoặc phím tắt, xem logo kênh, lọc theo nhóm, đánh dấu kênh yêu thích và xem lịch phát sóng (EPG).
- **Tích hợp liền mạch với Stream Tube**:
  - Hoạt động đồng nhất trên **Windows** và **Linux** (Wayland & X11).
  - Dùng chung trình phát `PlayerView`, Picture-in-Picture (PiP), trình phát thu nhỏ, tỷ lệ khung hình, xoay hình, tăng tốc phần cứng (`hwdec`) và bộ phím tắt tùy chỉnh.
  - Không làm ảnh hưởng tới lịch sử xem YouTube, SponsorBlock, DeArrow hay hiệu năng khởi động của phần YouTube.
  - Đồng bộ đầy đủ chuỗi giao diện trên toàn bộ **16 ngôn ngữ** (tiếng Anh gốc + 15 tệp trong `src/i18n/locales/`).
- **Giới hạn đã biết**:
  - Hỗ trợ các nguồn **không DRM / FTA / nguồn M3U cộng đồng / nguồn nội bộ** (HLS `.m3u8`, MPEG-TS `.ts`, DASH `.mpd`, HTTP/RTMP/RTSP).
  - Không hỗ trợ giải mã DRM độc quyền (Widevine / PlayReady) do `libmpv` thuần không tích hợp CDM.

---

## 2. Kiến trúc kỹ thuật đề xuất

Tận dụng tối đa các thành phần sẵn có trong dự án (Giai đoạn 1–3 **không cần thêm crate ngoài** vào `Cargo.toml`):

| Thành phần | Tái sử dụng sẵn có | Mở rộng mới |
|---|---|---|
| **Parser M3U & Quản lý nguồn** | `ureq` (tải URL, hỗ trợ proxy), `url` (kiểm tra URL) | `src/iptv/mod.rs`, `src/iptv/m3u.rs` |
| **Lưu trữ dữ liệu** | `rusqlite` (`src/store.rs`) | Bảng SQLite riêng (`iptv_sources`, `iptv_channels`, `iptv_favorites`, `iptv_epg`) |
| **Nhân phát luồng** | `libmpv` (`src/player/controller.rs`, `src/player/mpv.rs`) | Nhánh `Player::play_iptv(...)` tương tự `play_offline(...)` |
| **Proxy / Custom Headers** | `src/player/proxy.rs`, `http-header-fields` của `libmpv` | Truyền `User-Agent`, `Referer`, `Origin`, `Cookie` riêng theo từng kênh |
| **Giao diện** | `GPUI`, `PlayerView`, `image_cache`, `motion.rs` | `Route::Iptv` + trang `src/ui/pages/iptv.rs` |
| **Cài đặt & Phím tắt** | `src/store.rs`, `src/shortcuts.rs`, `src/ui/pages/settings.rs` | Tùy chọn bật/tắt IPTV, tự cập nhật nguồn, phím chuyển kênh lên/xuống |

---

## 3. Lộ trình triển khai theo giai đoạn

### Giai đoạn 1 — Nền tảng dữ liệu & Parser M3U/M3U8
> **Mục tiêu**: Đọc chuẩn mọi danh sách M3U/M3U8 phổ biến (kể cả định dạng list IPTV Việt Nam) và lưu trữ gọn trong SQLite.

- [ ] **Tạo module `src/iptv/`** (`mod.rs`, `m3u.rs`) và khai báo trong `src/main.rs`.
- [ ] **Xây dựng Parser M3U/M3U8 chuẩn**:
  - [ ] Đọc header `#EXTM3U` và thuộc tính `url-tvg` / `x-tvg-url` (đường dẫn EPG đi kèm list).
  - [ ] Parse `#EXTINF`: tên kênh, `tvg-id`, `tvg-name`, `tvg-logo`, `group-title`, `tvg-chno` (số kênh), `catchup` / `catchup-days`.
  - [ ] Hỗ trợ tùy chọn HTTP header theo kênh chuẩn VLC/Kodi/SimpleTV:
    - `#EXTVLCOPT:http-user-agent=...`, `#EXTVLCOPT:http-referrer=...`, `#EXTVLCOPT:http-origin=...`
    - `#KODIPROP:...` (nhận diện và cảnh báo rõ nếu kênh yêu cầu Widevine DRM)
    - Hậu tố URL dạng `http://...m3u8|User-Agent=...&Referer=...&Origin=...&Cookie=...`
    - Cú pháp SimpleTV dạng `$OPT:http-referrer=...$OPT:http-user-agent=...$OPT:http-origin=...$OPT:network-caching=...`
  - [ ] Chấp nhận cả tệp / URL có đuôi `.m3u`, `.m3u8` và `.txt` (phổ biến với danh sách IPTV cộng đồng Việt Nam).
  - [ ] Tự động gộp các kênh trùng tên/ID thành danh sách **nhiều nguồn dự phòng (mirrors/links)** giống cơ chế `TVSources` của Viet-SimpleTV (chuyển nguồn nhanh khi Link 1 lỗi).
- [ ] **Thiết kế lưu trữ SQLite** trong `src/store.rs` (hoặc `src/iptv/store.rs`):
  - [ ] Quản lý nhiều nguồn playlist (`url` hoặc đường dẫn tệp `.m3u`/`.m3u8`/`.txt` cục bộ, tên nguồn, trạng thái bật/tắt, thời điểm cập nhật gần nhất, chu kỳ tự làm mới).
  - [ ] Lưu danh sách kênh, nhóm kênh, kênh yêu thích (ghim lên đầu), lịch sử kênh IPTV vừa xem, kênh xem gần nhất để mở lại nhanh, và **nguồn phát thành công gần nhất (`last_working_source` / kiểu `LastPlay`)** cho từng kênh có nhiều link dự phòng.
- [ ] **Bảo mật & nguyên tắc nguồn nhập**:
  - [ ] Không hardcode sẵn URL máy chủ IPTV bên thứ ba vào mã nguồn ứng dụng; người dùng hoàn toàn chủ động thêm URL hoặc tệp cục bộ của riêng mình.
  - [ ] Chỉ cho phép giao thức luồng hợp lệ (`http://`, `https://`, `rtmp://`, `rtsp://`); chặn `file://` hoặc lệnh hệ thống từ playlist tải trên mạng.
  - [ ] Giới hạn dung lượng tối đa khi tải playlist từ URL (tránh tràn RAM nếu nhập nhầm link file lớn).
- [ ] **Unit test**: Viết bộ test cho parser M3U (list Việt Nam có dấu tiếng Việt, `#EXTVLCOPT`, `|Referer=...`, `$OPT:http-referrer=...`, nhiều mirror, dòng lỗi/rỗng).

**Tiêu chí hoàn thành Giai đoạn 1**: Nạp được cả URL `.m3u`/`.m3u8` và tệp cục bộ, parse chính xác tên/nhóm/logo/header/mirror và lưu/đọc ổn định từ SQLite.

---

### Giai đoạn 2 — Tích hợp nhân phát `libmpv` cho IPTV
> **Mục tiêu**: Phát mượt luồng truyền hình trực tiếp, chuyển kênh nhanh, tự khôi phục khi mạng chập chờn và tách biệt hoàn toàn với YouTube.

- [ ] **Thêm `Player::play_iptv(channel, stream_index, cx)`** trong `src/player/controller.rs`:
  - [ ] Bỏ qua toàn bộ luồng YouTube (không gọi Innertube/yt-dlp, không chạy SponsorBlock/DeArrow/RYD/chapter/storyboard, không ghi vào lịch sử xem YouTube).
  - [ ] Đánh dấu trạng thái luồng IPTV (`is_live = true` khi là kênh trực tiếp, ẩn thanh tua nếu không có DVR/timeshift, hiện huy hiệu `LIVE`).
- [ ] **Truyền cấu hình `libmpv` riêng cho từng kênh**:
  - [ ] Áp dụng `user-agent`, `referrer`, `http-header-fields` (Origin, Cookie, custom headers) cho đúng luồng đang phát và **reset sạch** khi chuyển về video YouTube (không làm rò header giữa các nguồn).
  - [ ] Tối ưu tham số mạng `libmpv` cho IPTV: `network-timeout`, `demuxer-lavf-o=reconnect=1,reconnect_streamed=1,reconnect_delay_max=5`, cấu hình cache nhỏ để chuyển kênh (zapping) nhanh.
  - [ ] Tôn trọng cài đặt `proxy` và `ipv4_only` của ứng dụng khi người dùng bật.
- [ ] **Cơ chế tự động chuyển nguồn dự phòng (Auto-failover), `LastPlay` & Reconnect**:
  - [ ] Khi mở kênh có nhiều nguồn dự phòng, ưu tiên phát ngay **nguồn thành công gần nhất (`LastPlay`)** thay vì thử lại từ link đầu đã chết.
  - [ ] Khi luồng lỗi / timeout sau N giây: hiển thị thông báo ngắn, thử kết nối lại hoặc tự nhảy sang Link dự phòng tiếp theo của kênh đó và lưu lại nguồn mới hoạt động làm `LastPlay`.
- [ ] **Chọn chất lượng / Audio track / Phụ đề của luồng HLS/MPEG-TS**:
  - [ ] Đọc danh sách `track-list` trực tiếp từ `libmpv` (`vid`, `aid`, `sid`) để người dùng đổi độ phân giải HLS (Auto / 1080p / 720p...), đổi kênh thuyết minh/âm thanh gốc và bật phụ đề DVB/WebVTT nếu kênh có.

**Tiêu chí hoàn thành Giai đoạn 2**: Phát ổn định kênh HLS/TS (có và không có `Referer`/`User-Agent`), chuyển kênh liên tục không treo hoặc rò bộ nhớ, quay lại xem YouTube hoạt động bình thường 100%.

---

### Giai đoạn 3 — Giao diện xem IPTV kiểu Viet-SimpleTV
> **Mục tiêu**: Giao diện trực quan, tối ưu cho việc lướt và chuyển kênh truyền hình hằng ngày, đồng bộ chủ đề sáng/tối và hiệu ứng chuyển động của ứng dụng.

- [ ] **Điều hướng & Tích hợp App**:
  - [ ] Thêm `Route::Iptv` trong `src/ui/app.rs` và mục **IPTV** (icon `tv`) trên thanh bên trái (có thể ẩn/hiện trong Cài đặt).
  - [ ] Hỗ trợ mở nhiều tab, chế độ toàn màn hình, chế độ rạp phim, Picture-in-Picture (PiP) và trình phát thu nhỏ khi rời trang IPTV.
- [ ] **Bố cục 2 cột kiểu Viet-SimpleTV** (`src/ui/pages/iptv.rs`):
  - [ ] **Cột trình phát (chính)**: Nhúng `PlayerView`, thanh thông tin kênh ngay dưới hoặc OSD trên video (logo kênh, tên kênh, số kênh, nhóm, bộ chọn nhanh **Nguồn 1 / Nguồn 2 / ...**, nút Yêu thích, nút Mở trình phát ngoài, nút Tải lại luồng).
  - [ ] **Cột danh sách kênh (bên phải hoặc trái — có nút thu gọn để xem rộng)**:
    - Ô tìm kiếm kênh theo tên / số kênh (hỗ trợ tìm không dấu tiếng Việt, ví dụ gõ `vtv3` hoặc `bong da`).
    - Thanh chip lọc nhanh: **Tất cả**, **Yêu thích**, **Gần đây**, và danh sách **Nhóm kênh** (`group-title`).
    - Danh sách kênh cuộn ảo hóa / mượt (hỗ trợ danh sách vài nghìn kênh không giật), hiển thị logo kênh (tải qua `image_cache` có ảnh mặc định khi thiếu), tên kênh và trạng thái đang phát.
- [ ] **Hộp thoại Quản lý nguồn M3U**:
  - [ ] Thêm nguồn từ **URL** (dán link `.m3u`/`.m3u8`) hoặc **chọn tệp từ máy** (`prompt_for_paths`).
  - [ ] Bật/tắt, đổi tên, làm mới từng nguồn hoặc làm mới tất cả, xóa nguồn.
  - [ ] Hiển thị số lượng kênh & thời điểm cập nhật gần nhất của từng nguồn.
- [ ] **Phím tắt IPTV** (`src/shortcuts.rs` + `src/ui/app.rs`):
  - [ ] Thêm phím tắt tùy chỉnh: **Kênh tiếp theo** (`PageDown` hoặc `Shift+↓`), **Kênh trước đó** (`PageUp` hoặc `Shift+↑`), **Ẩn/hiện danh sách kênh**.
  - [ ] (Tùy chọn) Nhập số kênh bằng phím số khi đang ở trang IPTV để nhảy thẳng tới số kênh tương ứng.
- [ ] **Cài đặt & Đa ngôn ngữ**:
  - [ ] Thêm nhóm cài đặt **IPTV** trong `src/ui/pages/settings.rs`: bật/tắt mục IPTV trên thanh bên, tự động cập nhật nguồn khi mở ứng dụng, tự mở lại kênh xem gần nhất, User-Agent mặc định cho IPTV.
  - [ ] Đồng bộ toàn bộ chuỗi giao diện mới vào đủ **15 tệp ngôn ngữ** (`src/i18n/locales/*.json`) và đảm bảo `cargo test i18n` pass 100%.

**Tiêu chí hoàn thành Giai đoạn 3**: Người dùng thêm 1 link M3U bất kỳ và sử dụng được đầy đủ như một ứng dụng IPTV hoàn chỉnh ngay trong Stream Tube.

---

### Giai đoạn 4 — Lịch phát sóng EPG (XMLTV) & Quản lý kênh nâng cao
> **Mục tiêu**: Hoàn thiện trải nghiệm truyền hình chuyên nghiệp giống Viet-SimpleTV / TiviMate.

- [ ] **Hỗ trợ EPG chuẩn XMLTV (`.xml` và `.xml.gz`)**:
  - [ ] Tự động lấy link EPG từ `url-tvg` trong file M3U hoặc cho phép người dùng thêm URL EPG thủ công.
  - [ ] Tải và giải nén/parse ở background thread, lưu chỉ mục lịch phát sóng vào SQLite theo `tvg-id` / `tvg-name` (tự dọn chương trình cũ quá hạn để giữ DB nhẹ).
  - [ ] Hỗ trợ chỉnh lệch múi giờ (EPG time offset ± giờ).
  - [ ] Hiển thị trên UI:
    - Tên chương trình **Đang phát (Now)** + thanh tiến độ thời gian ngay trong dòng kênh & OSD trình phát.
    - Chương trình **Tiếp theo (Next)** và bảng lịch phát sóng trong ngày của kênh đang chọn.
- [ ] **Kiểm tra trạng thái kênh (Stream Health Check)**:
  - [ ] Công cụ kiểm tra nhanh kênh sống/chết theo nhóm (gửi HTTP HEAD/GET timeout ngắn song song có giới hạn luồng), gắn nhãn màu xanh/đỏ và tùy chọn ẩn kênh chết.
- [ ] **Quản lý danh sách kênh cá nhân**:
  - [ ] Ẩn nhóm kênh không xem (ví dụ: nhóm nước ngoài hoặc nhóm trùng lặp).
  - [ ] Tạo nhóm Yêu thích tùy chỉnh, kéo/sắp xếp thứ tự kênh yêu thích.

---

### Giai đoạn 5 — Tính năng mở rộng (Tùy chọn về sau)
> **Mục tiêu**: Mở rộng cho người dùng chuyên sâu sau khi Giai đoạn 1–4 đã ổn định.

- [ ] **Ghi hình luồng IPTV (Record)**: Ghi trực tiếp luồng đang xem ra tệp `.ts` / `.mp4` (tận dụng `stream-record` của `libmpv` hoặc `ffmpeg` sẵn có trong `src/downloads.rs`).
- [ ] **Timeshift / Xem lại (Catch-up TV)**: Hỗ trợ cú pháp catch-up chuẩn (`default`, `append`, `shift`, `flussonic`) cho các nguồn có lưu trữ phát lại.
- [ ] **Hỗ trợ Xtream Codes API**: Đăng nhập bằng `Server URL + Username + Password` để lấy trực tiếp danh sách Live TV / EPG mà không cần tự tạo link M3U.
- [ ] **Mở kênh IPTV trong trình phát ngoài**: Tái sử dụng `launch_external` trong `src/downloads.rs` (VLC, mpv, PotPlayer, MPC-HC...) kèm đúng header/URL.
- [ ] **Xuất / Nhập cấu hình IPTV**: Xuất toàn bộ nguồn M3U + danh sách yêu thích ra tệp JSON/M3U để sao lưu hoặc chuyển máy.

---

## 4. Kế hoạch kiểm thử (Test Plan)

- [ ] **Unit tests (`cargo test`)**:
  - Parser M3U: `#EXTINF`, thuộc tính có dấu ngoặc kép/ký tự đặc biệt, tiếng Việt UTF-8, `#EXTVLCOPT`, `|User-Agent=...&Referer=...`, cú pháp SimpleTV `$OPT:http-referrer=...$OPT:http-user-agent=...`, gộp mirror, chặn URL `file://`.
  - Lưu trữ SQLite: thêm/cập nhật/xóa nguồn, bảo toàn kênh yêu thích và nguồn `LastPlay` sau khi làm mới playlist.
  - EPG XMLTV: parse mốc thời gian kèm múi giờ (`YYYYMMDDHHMMSS +0700`), tìm đúng chương trình đang phát / tiếp theo.
  - `cargo test i18n`: khớp 100% khóa dịch trên cả 15 tệp ngôn ngữ.
- [ ] **Kiểm thử thực tế (Windows & Linux — X11/Wayland)**:
  - Nạp danh sách M3U lớn (> 1.000 kênh) → kiểm tra tốc độ parse, độ mượt khi cuộn và tìm kiếm.
  - Chuyển liên tục 20 kênh HLS/TS khác nhau → kiểm tra tốc độ lên hình, không rò RAM, không còn sót header cũ khi chuyển sang xem video YouTube.
  - Kiểm tra kênh có `Referer` / `User-Agent` tùy chỉnh, kênh rớt mạng (tự reconnect / nhảy sang link dự phòng).
  - Kiểm tra PiP, toàn màn hình, chế độ thu nhỏ cửa sổ và phím tắt chuyển kênh.

---

## 5. Nhật ký tiến độ

| Ngày | Giai đoạn | Trạng thái | Ghi chú |
|---|---|---|---|
| 2026-12-22 | Lập kế hoạch | Hoàn thành | Khởi tạo tài liệu lộ trình `IPTV_ROADMAP.md` |
| — | Giai đoạn 1 | Chưa bắt đầu | Parser M3U/M3U8 & lưu trữ SQLite |
| — | Giai đoạn 2 | Chưa bắt đầu | Tích hợp nhân phát `libmpv` cho IPTV |
| — | Giai đoạn 3 | Chưa bắt đầu | Giao diện 2 cột kiểu Viet-SimpleTV & đa ngôn ngữ |
| — | Giai đoạn 4 | Chưa bắt đầu | Lịch phát sóng EPG (XMLTV) & quản lý nâng cao |
| — | Giai đoạn 5 | Chưa bắt đầu | Tính năng mở rộng (Record, Catch-up, Xtream...) |

