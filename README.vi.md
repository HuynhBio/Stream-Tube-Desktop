<p align="center">
  <img src="assets/logo.png" alt="Stream Tube" width="110">
</p>

<h1 align="center">Stream Tube</h1>

<p align="center">
  Ứng dụng YouTube gốc (native) nhanh, không quảng cáo cho <b>Windows</b> và <b>Linux</b>.<br>
  Xây dựng bằng Rust, <a href="https://www.gpui.rs">GPUI</a> và <a href="https://mpv.io">libmpv</a>.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux-0078D6" alt="Windows và Linux">
  <img src="https://img.shields.io/badge/built%20with-Rust-B7410E" alt="Rust">
  <img src="https://img.shields.io/badge/version-HuynhBioPatch--0.0.2-5B5FC7" alt="HuynhBioPatch-0.0.2">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="Giấy phép MIT">
</p>

<p align="center">
  <a href="README.md">English</a> · <b>Tiếng Việt</b>
</p>

<p align="center">
  <img src="docs/screenshots/home.png" alt="Stream Tube" width="880">
</p>

## Tính năng chính

- **Không quảng cáo & lọc nội dung thông minh**: Không quảng cáo đầu/giữa/tài trợ; tích hợp sẵn **SponsorBlock**, **DeArrow**, **Return YouTube Dislike**, tự động **gắn nhãn video AI** và bộ lọc nội dung chi tiết.
- **Trình phát libmpv & bộ lấy nguồn đa client tốc độ cao**: Hỗ trợ đến 4K, giải mã phần cứng, ưu tiên codec (AV1/VP9/H.264 — **Enhanced bitrate** chỉ ghi đè khi có luồng Premium thực sự), chọn client linh hoạt (`Tự động`, `TV`, `visionOS`, `Android VR`, `yt-dlp`) tự động dự phòng sang `yt-dlp` kèm **tải trước song song (parallel opening prefetch)** cho cả luồng HLS và Adaptive DASH EDL, thanh tiêu đề & tên kênh kiểu YouTube phía trên video, tùy biến phụ đề, danh sách chương, tỷ lệ siêu rộng, xoay video, lặp A-B, tua từng khung hình, chế độ Âm nhạc, **tự nhận diện trình phát bên ngoài** đã cài trên máy (VLC, mpv, MPC-HC/BE, PotPlayer, Celluloid, Haruna,...) và **tự động dừng thông minh** khi cửa sổ thu nhỏ hoặc bị cửa sổ khác che khuất (không dừng nhầm khi chia đôi màn hình hoặc ở chế độ Âm nhạc, hỗ trợ Windows & Linux).
- **Hình trong hình (PiP) & Mini-player đa màn hình**: Thay đổi kích thước tự do từ 4 cạnh & 4 góc, luôn mở gọn tại góc dưới bên phải đúng màn hình đang chứa cửa sổ Stream Tube và phóng to trở về đúng hiện trạng tab/video trước đó; tự động hiện **trình phát thu nhỏ khi cuộn trang** xem video xuống phần bình luận (mặc định bật, có thể tắt trong Cài đặt).
- **Đa cửa sổ, thanh điều khiển thích ứng & tab kiểu trình duyệt**: Kéo-thả tách/gộp tab giữa nhiều cửa sổ (cửa sổ mới kế thừa kích thước cửa sổ gốc và tự căn nằm gọn trong vùng làm việc màn hình), thanh điều khiển phía trên tự thu gọn kèm menu tràn để không mất biểu tượng truy cập nhanh khi thu hẹp cửa sổ, giữ đúng thứ tự các tab mở ngầm (chuột giữa / `Ctrl+Click`), **Tab ẩn danh**, mở nhanh link YouTube (`Ctrl+O`), mặc định khôi phục trạng thái phiên trước khi khởi động và phát độc lập nhiều tab.
- **Chuyển động giao diện mượt trên cả Windows & Linux**: Ngăn kéo menu trượt kiểu YouTube web và hệ thống hiệu ứng dựng bằng GPU trên toàn ứng dụng (không gây giật bố cục lưới trên cả Windows, Wayland và X11), cho phép chuyển đổi giữa 4 chế độ (**Tiêu chuẩn**, **Uyển chuyển**, **Tối giản**, **Tắt**).
- **Trực tiếp, Công chiếu & Shorts**: Luôn mở livestream ngay tại **mép trực tiếp** kèm nút `LIVE` lớn dễ bấm để nhảy về giây mới nhất, chọn chất lượng HLS, khung chat trực tiếp, màn hình chờ công chiếu (ảnh nền + đúng múi giờ máy), hiển thị **số người đang xem theo thời gian thực** (thumbnail, trình phát, mini-player, PiP), trình phát Shorts có nút **Tự lướt** và tùy chọn hiện ngày đăng & lượt xem.
- **Quản lý kênh đăng ký thông minh**: Hỗ trợ đăng ký cục bộ hoặc đồng bộ Google, **Kênh yêu thích**, tự động phân loại & tạo tab riêng cho **Trực tiếp** (gồm cả đang công chiếu), **Sắp trực tiếp** (gồm cả sắp công chiếu, sắp xếp theo thời gian chờ ngắn nhất và lọc sự kiện đã quá giờ), **Video mới**, lọc **Kênh lâu không đăng** (tính cả Shorts) và **Kênh đã xóa / bị khóa** kèm hủy đăng ký hàng loạt.
- **Dịch miễn phí tích hợp sẵn**: Google Translate & Microsoft/Bing (tự dự phòng) hỗ trợ **tùy chỉnh ngôn ngữ nguồn** (tự nhận diện hoặc chọn thủ công), menu dịch nhanh trên thanh trên cùng (nhóm gọn 16 ngôn ngữ ứng dụng + *Ngôn ngữ khác*), **dịch phụ đề theo thời gian thực** giữ nguyên kích thước phụ đề gốc (có chế độ song ngữ), **dịch từng tin nhắn Live chat**, **bình luận**, **mô tả video** và **bôi đen văn bản**.
- **Nhận diện nhạc miễn phí**: Hiển thị thẻ *Nhạc trong video này* (Content ID) kết hợp nút **Nhận diện nhạc** dùng dấu vân tay âm thanh **Shazam v2** thuần Rust ngay trên trình phát (không cần API key).
- **Xem offline & tải xuống**: Thư viện **Video offline** tách biệt (mặc định bật ở mức 720p), tự động chuyển chế độ offline khi mất mạng, nút chọn nhanh & mở thư mục trực tiếp cho cả thư mục tải xuống và lưu offline, bảng **quản lý dung lượng ổ đĩa** (GB/% & biểu đồ Thanh/Tròn) kèm cảnh báo & giới hạn khóa tùy chỉnh; tải video đa luồng âm thanh & phụ đề qua `yt-dlp` và `FFmpeg`.
- **Cài đặt 8 mục gọn gàng & 16 ngôn ngữ đồng bộ**: Bố cục 8 mục chia thẻ nhóm con rõ ràng, menu thả xuống hiển thị nổi không bị khung che và tự cuộn tới tùy chọn đang chọn, tùy chỉnh phím tắt đầy đủ kèm tìm kiếm trực tiếp; đồng bộ toàn bộ **16 ngôn ngữ** (`en`, `vi`, `ar`, `az`, `de`, `es-419`, `fr`, `ja`, `kk`, `pl`, `pt`, `ru`, `tr`, `uk`, `zh-CN`, `zh-TW`).
- **Tăng cường bảo mật & Chế độ di động (Portable)**: Đã gỡ bỏ tự động cập nhật ngầm; ghim phiên bản trình giải JS YouTube (`yt-dlp/ejs 0.9+`) kiểm tra SHA-256, chạy trong sandbox (Deno không cấp quyền kèm tự động dự phòng sang QuickJS tích hợp) và chỉ cập nhật thủ công/khi giải mã lỗi; kiểm tra chặt liên kết `http`/`https` và giải nén an toàn. Tạo file rỗng `streamtube.portable` cạnh file thực thi để lưu gọn `config/`, `offline/`, `yt-dlp/` và `ffmpeg/` trong cùng thư mục.

## Cài đặt

Tải bản phát hành mới nhất cho Windows (`.exe` / `.zip`) hoặc Linux (`.deb`, `.rpm`, `.AppImage`, `.tar.gz`) tại trang [Releases](https://github.com/HuynhBio/Stream-Tube-Desktop/releases), hoặc biên dịch từ mã nguồn bên dưới.

### Chế độ di động (Portable)

Tạo một file rỗng tên `streamtube.portable` cạnh file thực thi:

```powershell
# Windows (PowerShell)
New-Item -ItemType File -Path .\streamtube.portable
```
```sh
# Linux
touch ./streamtube.portable
```

Toàn bộ cấu hình/CSDL (`config/`), công cụ (`yt-dlp/`, `ffmpeg/`) và video offline (`offline/`) sẽ lưu gọn trong thư mục chạy. Xóa file này để quay về chế độ bình thường.

## Biên dịch từ mã nguồn

Yêu cầu **Rust 1.92+**. Trên Windows, `build.rs` tự động tìm hoặc tải sẵn `libmpv-2.dll` và `vulkan-1.dll` (giấy phép đi kèm trong `assets/licenses/`).

```powershell
git clone https://github.com/HuynhBio/Stream-Tube-Desktop.git
cd Stream-Tube-Desktop
cargo build --release
```

Trên Linux, cài các gói trong [`.github/workflows/linux.yml`](.github/workflows/linux.yml) trước khi chạy `cargo build --release`.

## Giấy phép

[MIT](LICENSE) · Dự án độc lập, không liên kết với YouTube hay Google.
*(Bản mô tả chi tiết cũ được lưu dự phòng tại [README.vi.backup.md](README.vi.backup.md).)*
