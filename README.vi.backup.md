<p align="center">
  <img src="assets/logo.png" alt="Stream Tube" width="120">
</p>

<h1 align="center">Stream Tube</h1>

<p align="center">
  Ứng dụng YouTube gốc (native) cho Windows và Linux.<br>
  Không cần trình duyệt, không quảng cáo, không theo dõi. Tích hợp sẵn SponsorBlock, DeArrow và Return YouTube Dislike.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/platform-Windows%20%7C%20Linux-0078D6" alt="Windows và Linux">
  <img src="https://img.shields.io/github/v/release/Avaneesh-Inamdar/Stream-Tube-Desktop?include_prereleases&sort=semver&label=release" alt="Phiên bản mới nhất">
  <a href="https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop/releases"><img src="https://img.shields.io/github/downloads/Avaneesh-Inamdar/Stream-Tube-Desktop/total?label=downloads&color=FF0033&cacheSeconds=3600" alt="Tổng lượt tải"></a>
  <img src="https://img.shields.io/badge/built%20with-Rust-B7410E" alt="Rust">
  <img src="https://img.shields.io/badge/license-MIT-green" alt="Giấy phép MIT">
</p>

<p align="center">
  <a href="README.md">English</a> · <b>Tiếng Việt</b>
</p>

<p align="center">
  <img src="docs/screenshots/home.png" alt="Trang chủ" width="900">
</p>

## Lý do tạo ra dự án

Mục tiêu của Stream Tube là mang YouTube lên máy tính mà không phải mở tab trình duyệt, không quảng cáo, không rác tự động phát và không đoạn quảng cáo tài trợ. Các lựa chọn hiện có thường là ứng dụng Electron nặng nề hoặc giao diện web dễ lỗi.
Stream Tube là một ứng dụng gốc (native) duy nhất: giao diện được dựng bằng GPU thông qua [GPUI](https://github.com/zed-industries/zed/tree/main/crates/gpui), còn video phát qua libmpv, giúp khởi động nhanh và cuộn mượt ngay cả với danh sách video lớn.

## Tính năng nổi bật

**Không quảng cáo ở bất kỳ đâu**
- Không quảng cáo đầu, giữa hay lớp phủ video: ứng dụng phát trực tiếp luồng video nên quảng cáo của YouTube không bao giờ được tải
- Không video được tài trợ, banner hay thẻ quảng cáo trong Trang chủ, Tìm kiếm hoặc Shorts
- Tự động bỏ qua các đoạn quảng cáo tài trợ trong video nhờ SponsorBlock
- Không cần cài hay cập nhật tiện ích chặn quảng cáo

**Trải nghiệm xem video**
- Đầy đủ Trang chủ, Shorts, Kênh đăng ký, danh mục Khám phá, Trang kênh (bao gồm khóa học và chương trình), và Danh sách phát
- Tìm kiếm với bộ lọc, gợi ý, tìm kiếm gần đây và tự động tải thêm kết quả khi cuộn
- Trang chủ cá nhân hóa không cần tài khoản: mục "Dành cho bạn" gợi ý video liên quan đến lịch sử xem/tìm kiếm cục bộ kết hợp video mới từ các kênh đã đăng ký. Khi đăng nhập, Trang chủ hiển thị bảng tin YouTube cá nhân của bạn
- Thẻ *Mới tải lên gần đây* trên Trang chủ, hiển thị video mới nhất trong 2 tuần qua
- Rê chuột vào tiêu đề video trong lưới hoặc danh sách để xem đầy đủ tiêu đề
- `Ctrl+Click` hoặc click chuột giữa vào video/mục thanh bên để mở trong tab nền; hỗ trợ `Ctrl+Tab`, `Ctrl+1…9`, `Ctrl+T` mở tab mới và `Ctrl+W` đóng tab
- **Đa cửa sổ & quản lý tab kiểu trình duyệt**: mở nhiều cửa sổ Stream Tube độc lập (`Ctrl+N`, nút trên thanh tiêu đề hoặc tham số `--new-window`), mỗi cửa sổ có trình phát riêng. Hỗ trợ kéo-thả tab mượt như trình duyệt: kéo để sắp xếp trực tiếp trên thanh tab, kéo tab ra ngoài để tách thành cửa sổ mới ngay tại vị trí thả, hoặc kéo sang cửa sổ khác (hiện thanh chỉ báo đúng vị trí chèn) để gộp tab vào bất kỳ vị trí nào — duy trì nguyên trạng thái trang và video đang phát mà không cần tải lại, đồng thời tự động đóng cửa sổ nguồn khi chỉ còn 1 tab (cũng có sẵn *Chuyển tab sang cửa sổ mới* / *Gộp tất cả cửa sổ* trong menu chuột phải tab)
- **Tab ẩn danh không đăng nhập**: mở tab ẩn danh tách biệt (`Ctrl+Shift+N`, nút ẩn danh trên thanh tiêu đề/thanh tab hoặc *Mở trong tab ẩn danh* ở menu chuột phải) để duyệt và xem video không dùng tài khoản Google, không lưu lịch sử xem/tìm kiếm mà vẫn giữ nguyên phiên đăng nhập ở các tab thường
- **Mở liên kết YouTube nhanh**: bấm `Ctrl+O` hoặc nút liên kết trên thanh tiêu đề (và menu tài khoản) để mở trực tiếp mọi đường dẫn YouTube (video, Shorts, phát trực tiếp, danh sách phát, kênh, `@handle`, mốc thời gian như `t=1m30s`, `streamtube://`) hoặc ID video 11 ký tự — tự động điền sẵn nếu clipboard đang chứa liên kết YouTube
- Nút Quay lại / Tiến tới trên thanh tiêu đề và nút chuột tiến/lùi đều hoạt động
- Hỗ trợ phát và tải video YouTube Kids như bình thường
- Khôi phục chú thích (annotations) cổ điển của YouTube từ kho lưu trữ (có thể tắt trong *Cài đặt → Tính năng cao cấp* hoặc menu bánh răng trình phát)
- Hiển thị đúng thứ tự chữ viết từ phải sang trái (tiếng Ả Rập, Do Thái…)
- Trình phát **libmpv** hỗ trợ giải mã phần cứng, chọn codec ưu tiên (AV1, VP9, H.264), độ phân giải từ 360p đến 4K, tốc độ bit nâng cao, điều chỉnh tốc độ (nhớ theo từng kênh hoặc toàn cục), tùy biến phụ đề (phông chữ, màu sắc, độ mờ, nền, viền có xem trước trực tiếp), chương video và ảnh xem trước trên thanh tua
- Bảng danh sách chương (Chapters) ngay cạnh trình phát kèm ảnh thu nhỏ
- Mốc thời gian trong mô tả và bình luận cho phép tua nhanh và cuộn về trình phát
- Tự động nhớ vị trí xem dở, nhớ chất lượng gần nhất, tự phát tiếp hoặc lặp lại, phát toàn bộ danh sách phát theo hàng đợi
- Tùy chọn *Tiêu đề gốc của video* trong Cài đặt
- Hỗ trợ **Hình trong hình (PiP)** dạng trình phát thu gọn trong ứng dụng hoặc cửa sổ nổi trên các ứng dụng khác (cho phép thay đổi kích thước tự do từ 4 cạnh và 4 góc), chế độ Rạp chiếu phim và Toàn màn hình
- Tiếp tục phát khi thu nhỏ hoặc tự tạm dừng/phát lại; hỗ trợ điều khiển media của Windows và thu nhỏ xuống khay hệ thống (Windows)
- Chế độ **Âm nhạc** kiểu YouTube Music với thanh phát phía dưới mọi trang và góc nhìn *Đang phát*
- **Phát qua mạng LAN (Cast over LAN)**: chia sẻ liên kết tạm trên điện thoại cùng mạng để gửi link YouTube phát trên máy tính
- **Phát độc lập trên từng tab**: phát tối đa 3 tab cùng lúc với hàng đợi riêng
- **Phát trực tiếp & Công chiếu** hỗ trợ chọn độ phân giải cụ thể (tách đầy đủ các mức chất lượng HLS bên cạnh *Tự động*), khung trò chuyện trực tiếp, **màn hình chờ công chiếu/sắp trực tiếp** giống YouTube web (ảnh nền thumbnail + giờ bắt đầu theo múi giờ máy), và **số người đang xem theo thời gian thực** trên thumbnail, trang Quản lý kênh và thẻ con mắt đỏ góc trên phải của trình phát, cửa sổ thu nhỏ & PiP (có tùy chọn bật/tắt riêng cho trực tiếp và công chiếu trong *Cài đặt → Nội dung*)
- Trình phát **Shorts** dạng dọc có nút bật/tắt nhanh **Tự lướt**, hỗ trợ hiển thị **ngày đăng và lượt xem** trên thẻ & trình phát Shorts (có công tắc bật/tắt riêng trong *Cài đặt → Nội dung*), bình luận, phản hồi và nút tải xuống ngay trên trình phát
- Nhấn giữ phím `Space` hoặc nhấn giữ vào video để phát tốc độ 2x; dùng `+`/`-` hoặc `>`/`<` để tăng/giảm tốc độ mỗi 0.25x
- Xem trước khi rê chuột lên ảnh thu nhỏ (có thanh tua)
- **Nhãn chất lượng video trên ảnh thu nhỏ**: tự động hiển thị độ phân giải online cao nhất có thể phát (ví dụ `Online · 4K`, `Online · 1080p`) trên ảnh thu nhỏ (có thể bật/tắt trong *Cài đặt → Chung → Hiển thị chất lượng video trên ảnh thu nhỏ*)
- Biểu đồ đoạn được phát lại nhiều nhất (Most replayed) kèm nút nhảy tới đoạn chính, hiệu ứng ánh sáng nền (ambient glow), ép chọn âm thanh gốc thay vì lồng tiếng tự động
- Tùy chỉnh tỷ lệ khung hình cho màn hình siêu rộng (21:9, 18:9, 32:9, *Tự động* cắt viền đen, *Thu phóng* hoặc *Kéo giãn*, phím `Z`)
- Nút **chụp ảnh màn hình** ngay trên thanh điều khiển trình phát
- **Nút xoay video nhanh ngay trên thanh điều khiển**: bấm để xoay lần lượt `90° → 180° → 270° → 0°` (sử dụng bộ lọc video của mpv nên hoạt động ổn định trên cả Windows và Linux)
- **Nhận diện nhạc trong video hoàn toàn miễn phí** (không cần API key): tự động hiển thị thẻ *Nhạc trong video này* từ YouTube Content ID ngay dưới phần mô tả khi có, kết hợp nút **Nhận diện nhạc** trực tiếp trên thanh điều khiển trình phát giúp ghi mẫu âm thanh 12 giây qua FFmpeg (tự động thử đa cửa sổ và dự phòng nhiều luồng âm thanh) và tạo dấu vân tay âm thanh Shazam v2 thuần Rust để nhận diện bài hát đang phát, hiện thẻ nổi kèm ảnh bìa, tên album, nút tìm nhanh trên YouTube và sao chép tên bài hát
- Tua từng khung hình bằng `,` / `.` khi đang tạm dừng
- Bình luận sắp xếp theo Hàng đầu, Theo thời gian hoặc Mới nhất; hỗ trợ ảnh động GIF, nhãn dán, emoji kênh, trả lời theo nhánh, thích và đăng bình luận
- **Bộ công cụ dịch miễn phí tích hợp sẵn** (Google Translate & Microsoft / Bing, tự động chuyển dự phòng khi lỗi):
  - **Dịch phụ đề video theo thời gian thực**, hỗ trợ chế độ **phụ đề song ngữ** (hiện bản gốc phía trên bản dịch) cùng **ngôn ngữ đích** và **bộ dịch tách riêng** với dịch chung, bật/tắt trong menu Phụ đề/CC hoặc *Cài đặt → Phát lại*
  - **Dịch từng tin nhắn trò chuyện trực tiếp (Live chat) khi cần**: di chuột vào bất kỳ tin nhắn nào trong khung Live chat để dịch riêng tin nhắn đó (hỗ trợ ngôn ngữ đích, bộ dịch và chế độ song ngữ tách riêng)
  - Dịch **bình luận**, **phản hồi** và **mô tả video** trong một chạm và chuyển qua lại với bản gốc tức thì (giữ nguyên mốc thời gian, liên kết và emoji kênh)
  - Bôi đen bất kỳ đoạn văn bản nào và chuột phải để dịch nhanh trong cửa sổ nổi góc trên bên phải
  - Tùy chọn **ngôn ngữ đích độc lập** (không phụ thuộc ngôn ngữ giao diện) và **bộ dịch** trong *Cài đặt → Chung* hoặc nút quả địa cầu trên thanh tiêu đề
- **Tùy chỉnh phím tắt (*Cài đặt → Phím tắt*)**: cho phép đổi phím tắt cho phát/tạm dừng, tua, âm lượng, phụ đề, toàn màn hình, chế độ rạp, PiP, xoay video, lặp A-B, chọn ô tìm kiếm và hàng đợi, tự phát hiện trùng phím, đặt lại mặc định và tự cập nhật gợi ý phím tắt trên các nút điều khiển
- Phản hồi trực quan ngay trên khung video khi bấm phím tắt
- "Mở bằng trình phát ngoài" (VLC, mpv hoặc trình phát mặc định) và tiếp tục từ đúng vị trí đang xem
- Menu chuột phải trên video: lặp lại, sao chép liên kết (kèm mốc thời gian), chụp ảnh màn hình và **Thống kê chi tiết (Stats for nerds)** (`Shift+I`)

**Tiết kiệm dữ liệu**
- Chế độ **Chỉ âm thanh** chỉ tải luồng tiếng cho podcast, nhạc và talkshow
- Cho phép đặt chất lượng mặc định thấp hơn, tắt xem trước khi rê chuột hoặc ảnh xem trước thanh tua

**Tính năng cao cấp hoàn toàn miễn phí**
- Không quảng cáo, phát nền, Hình trong hình, tải xuống, nhảy nhanh đoạn chính và tốc độ bit nâng cao đều hoạt động không cần YouTube Premium hay đăng nhập

**Giảm nhiễu và lọc nội dung thông minh**
- **SponsorBlock** tùy chỉnh hành vi theo từng loại đoạn (tự động bỏ qua, hỏi trước, chỉ đánh dấu hoặc bỏ qua) và thống kê đóng góp cá nhân
- **DeArrow**: hiển thị tiêu đề và ảnh thu nhỏ do cộng đồng đóng góp
- **Return YouTube Dislike**: hiển thị số lượt không thích
- **Tự động phát hiện & gắn nhãn video AI**: tự động nhận diện và đánh dấu các video thuộc nhóm **AI** (video do AI tạo, màu tím), **Có dùng AI** (sử dụng công cụ/giọng AI hoặc có nhãn công bố AI chính thức từ YouTube, màu xanh dương), và **Nghi là AI** (màu hổ phách) trên ảnh thu nhỏ, kết quả tìm kiếm và trang xem video. Ứng dụng kiểm tra nền công bố AI chính thức và mô tả đầy đủ để nhãn hiện ngay trên thumbnail mà không cần mở video (bật/tắt trong *Cài đặt → Bộ lọc nội dung*)
- Ẩn Shorts, phát trực tiếp, công chiếu, video hội viên, video đã xem, bình luận, video liên quan, mô tả, chương, ảnh đại diện kênh, lượt xem và mục Khám phá
- Chặn kênh hoặc từ khóa trên toàn bộ bảng tin, hỗ trợ nhập danh sách chặn từ FreeTube

**Dữ liệu thuộc về bạn**
- **Kênh đăng ký cục bộ**: tự lấy bảng tin trực tiếp từng kênh mà không cần tài khoản
- **Kênh yêu thích**: ghim các kênh hay xem nhất vào mục *Kênh yêu thích* riêng ngay phía trên *Kênh đăng ký* trên thanh bên trái (ghim trực tiếp từ trang kênh, chuột phải trên thanh bên hoặc menu thẻ video)
- **Theo dõi & quản lý tình trạng kênh đăng ký** (thanh bên trái, *Quản lý kênh* và các tab riêng trên trang kênh):
  - Tự động phát hiện và tách biệt **Đang trực tiếp**, **Đang công chiếu**, **Sắp phát trực tiếp**, **Sắp công chiếu** (sắp xếp theo thời gian chờ ngắn nhất lên trước, gắn nhãn thời gian chờ / ngày giờ trên thumbnail), và **Video mới**, kèm biểu tượng trạng thái trên thanh bên trái và các tab riêng ngay trong trang kênh
  - Bộ lọc **Kênh lâu không đăng** (`> 3 tháng / 6 tháng / 1 năm / 2 năm`, tính cả Shorts) và phát hiện **Kênh đã xóa / bị khóa** kèm nút hủy đăng ký hàng loạt
- Đăng nhập tài khoản Google (qua `youtube.com/activate`) để đồng bộ Trang chủ, Kênh đăng ký, Danh sách phát, Video đã thích, Lịch sử xem và Tìm kiếm gần đây
- **Yêu thích cục bộ** không cần đăng nhập, tách biệt rõ ràng với danh sách phát trên tài khoản YouTube
- Dữ liệu lịch sử, xem sau, yêu thích và danh sách phát lưu trong SQLite cục bộ; hỗ trợ nhập/xuất từ YouTube Takeout, NewPipe, FreeTube, OPML hoặc bản sao lưu đầy đủ

**Xem offline độc lập**
- Thư viện **Video offline** tách biệt hoàn toàn với Tải xuống: lưu video trực tiếp từ trình phát hoặc menu video, và xem ngay trong Stream Tube khi không có mạng
- Tự động chuyển sang chế độ offline khi mất kết nối internet: hiển thị cảnh báo mất mạng, hiển thị danh sách video offline ngay trên *Trang chủ* và mặc định phát bản offline
- **Quản lý dung lượng lưu trữ**: bảng thống kê dung lượng ổ đĩa ngay trong trang *Video offline* hỗ trợ chuyển đổi **GB / %** và biểu đồ **Thanh / Tròn**, kèm **cảnh báo ổ đĩa gần đầy** (mặc định 80%) và **giới hạn khóa lưu offline** (mặc định 95%, tự khóa lưu và hiện cảnh báo trên thanh tiêu đề) tùy chỉnh tự do
- Tùy chỉnh trong *Cài đặt → Offline*: bật/tắt tính năng, chọn thư mục lưu riêng (hỗ trợ di chuyển dữ liệu sang thư mục mới hoặc xóa dữ liệu cũ) và chọn chất lượng lưu (*Thấp 360p*, *Trung bình 720p*, *Cao 1080p* hoặc *Tối đa*)

**Tải xuống linh hoạt**
- Nút **Tải xuống** ngay trên thanh điều khiển trình phát với bảng chọn trực tiếp: chọn chất lượng video, chất lượng âm thanh, bật **Chỉ âm thanh**, chọn **một hoặc nhiều kênh âm thanh** (cho video đa ngôn ngữ) và chọn **một hoặc nhiều phụ đề** (`.srt`) để tải cùng lúc
- Tải video/âm thanh ở mọi chất lượng qua `yt-dlp`, kèm chương SponsorBlock và trình quản lý tiến trình tải
- Có sẵn tùy chọn *MP4 (H.264 + AAC, 1080p)* tương thích cao với TV và đầu phát cũ
- Tải bản ghi lời thoại (`.txt`) hoặc phụ đề có mốc thời gian (`.srt`)
- Tự động dự phòng bộ tải tích hợp (360p/720p hoặc âm thanh) khi chưa có `yt-dlp`
- Hỗ trợ tải sẵn `yt-dlp` và `FFmpeg` ngay trong ứng dụng trên Windows và Linux (*Cài đặt → Tải xuống*) hoặc tùy chỉnh đường dẫn riêng (tự ưu tiên thư mục file thực thi ở chế độ di động và ưu tiên hệ thống ở chế độ thường)

**Mở từ trình duyệt & Mạng**
- [Userscript Stream Tube](userscript/stream-tube.user.js) thêm nút *Open in Stream Tube* (hoặc `Alt+S`) trên youtube.com
- Hỗ trợ giao thức `streamtube://open?url=<link YouTube>`
- Hỗ trợ proxy HTTP/SOCKS, chế độ chỉ IPv4, chọn client phát (TV, visionOS, Android VR hoặc yt-dlp), chọn Wayland hoặc X11 trên Linux

**Giao diện tùy biến & Đa ngôn ngữ**
- Chủ đề Tối, Sáng hoặc theo hệ thống; 7 màu nhấn đồng bộ cả biểu tượng ứng dụng
- Tùy chỉnh tỷ lệ giao diện, mật độ, bo góc thumbnail, số cột lưới, trang khởi động (Trang chủ, Kênh đăng ký, Lịch sử hoặc **Giữ nguyên trạng thái trước khi tắt** để khôi phục toàn bộ các thẻ và trang đang mở trước khi thoát, trừ trang Cài đặt), ngôn ngữ và khu vực
- Hỗ trợ **15 ngôn ngữ giao diện** bao gồm Tiếng Việt, Tiếng Anh, Ả Rập, Azerbaijan, Đức, Tây Ban Nha (Mỹ Latinh), Pháp, Nhật, Kazakh, Ba Lan, Bồ Đào Nha, Nga, Thổ Nhĩ Kỳ, Ukraina, Trung (Giản thể & Phồn thể)
- Tự động kiểm tra cập nhật mới khi khởi động và kiểm tra mã băm SHA-256 trước khi cài đặt

## Ảnh chụp màn hình

<table>
  <tr>
    <td><img src="docs/screenshots/live.png" alt="Phát trực tiếp kèm trò chuyện"></td>
    <td><img src="docs/screenshots/search.png" alt="Kết quả tìm kiếm"></td>
  </tr>
  <tr>
    <td align="center">Phát trực tiếp kèm trò chuyện</td>
    <td align="center">Tìm kiếm</td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/settings.png" alt="Cài đặt chung"></td>
    <td><img src="docs/screenshots/sponsorblock.png" alt="Cài đặt SponsorBlock"></td>
  </tr>
  <tr>
    <td align="center">Cài đặt</td>
    <td align="center">SponsorBlock và DeArrow</td>
  </tr>
  <tr>
    <td colspan="2" align="center"><img src="docs/screenshots/stats.png" alt="Thống kê chi tiết" width="60%"><br>Thống kê chi tiết (Stats for nerds)</td>
  </tr>
</table>

## Cài đặt

Tải bản phát hành mới nhất tại trang [Releases](https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop/releases).
Nếu gặp lỗi, vui lòng [mở một issue](https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop/issues).

- **Windows 10/11 (64-bit)**: chạy `StreamTube-<version>-setup.exe` (cài cho người dùng hiện tại, không cần quyền quản trị) hoặc giải nén bản portable `StreamTube-<version>-windows-x64.zip` và chạy `streamtube.exe` (đặt file `streamtube.portable` cạnh file thực thi để bật chế độ di động: toàn bộ config/DB lưu gọn trong `config/` và video offline cố định trong `offline/` ngay trong thư mục chứa file thực thi).
- **Debian, Ubuntu, Mint**:
  ```sh
  sudo apt install ./streamtube_1.0.7_amd64.deb
  ```
- **Fedora, openSUSE**:
  ```sh
  sudo dnf install ./streamtube-1.0.7.x86_64.rpm
  ```
- **Mọi bản phân phối Linux (x86_64) — AppImage** (tích hợp sẵn libmpv):
  ```sh
  chmod +x StreamTube-1.0.7-x86_64.AppImage
  ./StreamTube-1.0.7-x86_64.AppImage
  ```
- **Linux khác (x86_64, gói `.tar.gz`)**: giải nén và chạy `./install.sh`, cài thêm `libmpv`:
  ```sh
  sudo apt install libmpv2      # Debian 12+, Ubuntu 24.04+ (Ubuntu 22.04: libmpv1)
  sudo dnf install mpv-libs     # Fedora
  sudo pacman -S mpv            # Arch
  ```

Để tải video độ phân giải trên 360p, cần `yt-dlp` và `FFmpeg` (có thể tải trực tiếp trong *Cài đặt → Tải xuống*).

### Kích hoạt chế độ di động (Portable)

Để chạy Stream Tube hoàn toàn độc lập (dễ dàng mang theo trên USB hoặc chép sang máy khác):

1. Mở thư mục chứa file thực thi của Stream Tube (`streamtube.exe` trên Windows hoặc file chạy `streamtube` trên Linux).
2. Tạo một file rỗng tên **`streamtube.portable`** ngay trong thư mục đó:
   - **Windows (PowerShell)**:
     ```powershell
     New-Item -ItemType File -Path .\streamtube.portable
     ```
   - **Linux**:
     ```sh
     touch ./streamtube.portable
     ```
3. Mở lại Stream Tube. Khi phát hiện file `streamtube.portable`:
   - Toàn bộ file cấu hình và cơ sở dữ liệu (`settings.json`, `streamtube.db`) được tổ chức gọn trong `<thư mục file thực thi>/config/` (không ghi vào `%APPDATA%` hay `~/.local/share`).
   - `yt-dlp` và `FFmpeg` được lưu trong `<thư mục file thực thi>/yt-dlp/` và `<thư mục file thực thi>/ffmpeg/`.
   - Thư mục lưu video offline được cố định tại `<thư mục file thực thi>/offline/` (không thể thay đổi trong Cài đặt) và tự động nhận diện lại đường dẫn khi chép sang ổ đĩa hoặc máy tính khác.
   - Để tắt chế độ di động và quay về mặc định, chỉ cần xóa hoặc đổi tên file `streamtube.portable`.

## Biên dịch từ mã nguồn

Yêu cầu:
- **Rust 1.92 trở lên** ([rustup.rs](https://rustup.rs))
- **libmpv**: trên Windows, tải gói `mpv-dev-x86_64` từ [shinchiro's mpv builds](https://github.com/shinchiro/mpv-winbuild-cmake/releases) và đặt `libmpv-2.dll` vào `third_party/mpv/`
- **yt-dlp** (khuyến nghị) trong `PATH` hoặc chỉ định trong *Cài đặt → Backend & mạng*

Chạy lệnh biên dịch:

```powershell
git clone https://github.com/Avaneesh-Inamdar/Stream-Tube-Desktop.git
cd Stream-Tube-Desktop
cargo build --release
```

File thực thi nằm tại `target\release\streamtube.exe` (chép kèm `libmpv-2.dll` khi mang sang thư mục khác). Trên Linux, cài các gói trong [`.github/workflows/linux.yml`](.github/workflows/linux.yml) rồi chạy `cargo build --release`.

## Nơi lưu trữ dữ liệu

Lịch sử và kênh đăng ký được lưu tại `%APPDATA%\StreamTube\streamtube.db` (Windows) hoặc `~/.local/share/StreamTube/streamtube.db` (Linux), cài đặt nằm trong `settings.json` cùng thư mục. Có thể đổi thư mục dữ liệu bằng biến môi trường `STREAMTUBE_DATA_DIR`. Đặt file `streamtube.portable` cạnh file thực thi (Windows & Linux) để bật chế độ di động: toàn bộ cấu hình/CSDL lưu gọn trong `<thư mục file thực thi>/config/` và video offline cố định trong `<thư mục file thực thi>/offline/` (tự động nhận diện lại khi chép sang ổ đĩa hoặc máy khác).

## Cấu trúc dự án

```
src/
  api/          Innertube client, trích xuất luồng phát, đăng nhập, SponsorBlock/DeArrow/RYD, dịch bình luận, nhận diện nhạc
  player/       libmpv binding, bộ điều khiển phát, giao diện trình phát, proxy cục bộ
  ui/           khung ứng dụng, các trang (trang chủ, xem video, shorts, cài đặt, ...), thẻ, cửa sổ PiP
  i18n/         bản dịch giao diện, mỗi ngôn ngữ một file JSON trong locales/
  ai_detect.rs  tự động nhận diện & gắn nhãn video AI / nghi là AI và kiểm tra nền
  feed.rs       bảng tin đăng ký cục bộ, kiểm tra kênh đang live và đánh dấu kênh có video mới
  import.rs     nhập dữ liệu từ Takeout / NewPipe / FreeTube / OPML
  shortcuts.rs  tùy chỉnh phím tắt ứng dụng
  store.rs      lưu trữ SQLite
```

## Đóng góp & Ghi công

Hoan nghênh mọi Pull Request! Xem [CONTRIBUTING.md](CONTRIBUTING.md) để biết hướng dẫn chi tiết.

Stream Tube sử dụng các thư viện và dịch vụ mã nguồn mở: [mpv](https://mpv.io), [yt-dlp](https://github.com/yt-dlp/yt-dlp), [SponsorBlock](https://sponsor.ajay.app), [DeArrow](https://dearrow.ajay.app), [Return YouTube Dislike](https://returnyoutubedislike.com), [GPUI](https://www.gpui.rs), [FFmpeg](https://ffmpeg.org) và kho lưu trữ chú thích của [Archive Team](https://wiki.archiveteam.org/index.php/YouTube/Annotations).

Đây là dự án độc lập, không liên kết hoặc được bảo trợ bởi YouTube hay Google.

## Giấy phép

[MIT](LICENSE)

