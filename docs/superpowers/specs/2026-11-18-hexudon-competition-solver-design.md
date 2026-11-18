# HEXUDON — Thiết kế nâng cấp solver cho Procon Việt Nam và NAPROCK/JP

Ngày 18/11/2026. Hướng thiết kế và phạm vi đợt đầu đã được duyệt trong chat. Tài liệu này cụ thể hóa cách triển khai và nghiệm thu những mục 0–3 trong lộ trình đã duyệt.

## 1. Mục tiêu và phạm vi

Giữ ALNS, beam và route pool hiện tại. Đợt đầu xây đường đo A/B, sửa các bất biến của decoder và deadline, sửa cách ghi công cho toán tử, rồi thử lập lịch tanker giữa ngày và cuối ngày. Directed 2-Opt, Branch DP, HGS, sinh cột theo tín hiệu chain hiếm và rollout nhiều kịch bản thuộc các đợt tiếp theo. Kết quả replay và scrim sẽ quyết định thứ tự của chúng.

Chấm cả trận theo thứ tự từ điển `(unique_chains, daily_chains_sum, total_servings, -cumulative_response_time)`. Điểm nội bộ của decoder dùng để tìm kiếm. Hạng đấu trường với bot, vị trí khi đối chiếu bảng lịch sử và kết quả scrim được báo riêng. Đề, Q&A và định dạng trong [`official/`](../../../official/README.md) quyết định luật. Q&A JP [câu 56](../../../official/jp/docs/qa2.txt#L169) dùng thời gian đến lần nộp hợp lệ cuối mỗi ngày.

Tại thời điểm duyệt, `HEAD` là `7b89ba9` và workspace có thay đổi chưa commit. Build từ workspace đã qua 57 bài test. Hai lượt smoke release ở 250 ms/ngày, một luồng, ghi VN Mock `Q01` là `(20, 200, 570)` và JP `semi_m4` là `(18, 89, 96)`, cả hai có 0 ngày lỗi. Chúng chỉ xác nhận đường chạy benchmark. Baseline A phải được chụp từ **workspace hiện tại**, bao gồm các thay đổi nguồn có sẵn, và lưu riêng bên cạnh executable của B.

## 2. Mục 0 — Đường đo A/B và chấm đúng luật

[`main.rs`](../../../rust_v2/src/main.rs) tiếp tục điều phối đấu trường local và lấy kết quả từ [`server.rs`](../../../rust_v2/src/server.rs). Chế độ A/B nhận hai đường dẫn executable, danh sách slot và chế độ VN hoặc JP. Mỗi lượt có một slot A, một slot B và các đối thủ cố định ở những slot còn lại. Khi lặp, đảo slot A/B và thứ tự khởi động. Gán danh tính trước khi trận mở để thứ tự HTTP đăng nhập khỏi quyết định slot. Giữ chế độ selfplay một executable để kiểm thử tải và giao thức. Runner thu exit code, dọn các child process khi hết hạn và giữ log của lượt lỗi.

Server lưu lần nộp hợp lệ cuối trong cửa sổ ngày của từng đội, gắn với revision của `pending`. Đo thời gian bằng đồng hồ đơn điệu từ lúc ngày mở. Chụp lúc đọc xong request để đo độ trễ, và chỉ ghi thời điểm ấy nếu payload qua strict simulation và được cam kết cho đúng ngày. Validation và chuyển ngày phải dùng cùng trạng thái trận để revision không lọt sang ngày khác. VN kiểm tra `day` có trong payload. JP nhận mảng hành động không có trường ngày, vì vậy dùng cửa sổ nhận request của server và ghi thêm ngày client định nộp trong log scrim để phát hiện nộp nhầm sang ngày sau. Bài bị từ chối giữ nguyên revision hợp lệ trước đó. Nếu một đội không có lượt nộp hợp lệ, ghi rõ ngày bị lỡ và giữ quy tắc chờ tại chỗ. Không suy diễn thời gian chính thức cho ngày thiếu dữ liệu. Một lượt có ngày lỡ hạn không đạt cổng độ tin cậy.

Khi đối chiếu bảng lịch sử, chỉ dùng tiêu chí thời gian nếu cả hai phía có số liệu cùng ngữ nghĩa. Nếu thiếu tiêu chí thứ tư và ba tiêu chí đầu hòa, báo hòa theo ba tiêu chí. Kết quả từ bảng chỉ có top vài đội phải ghi rõ đó là vị trí so với mẫu có sẵn.

**Bài kiểm chứng**

- Test comparator bằng bốn cặp kết quả, mỗi cặp có đúng một tiêu chí quyết định. Thêm một ca hòa cả bốn tiêu chí và một ca bảng lịch sử thiếu thời gian.
- Trên local server, gửi bài đúng lần 1 và lần 2, tiếp theo là bài sai, bài sai ngày VN và bài quá hạn. Với JP, dùng ca gửi sau deadline ngày cuối để kiểm tra từ chối. Ở ca qua ranh giới giữa hai ngày JP, đối chiếu ngày client định nộp với ngày server nhận và báo lỗi nếu chúng lệch nhau. Kiểm tra bài cuối được tính điểm, timestamp, revision và số ngày có bài khớp nhau. Dùng đồng hồ điều khiển được cho các ca biên quanh deadline, sau đó chạy cả hai giao thức qua loopback thật. Thêm một ca client tắt giữa trận để xác nhận fallback và log ngày lỡ hạn.
- Chạy A/A đảo slot trước khi đo A/B. So artifact hash, cấu hình từng đội và state đầu ngày. Dùng replay hoặc fixture clock để kiểm tra hai executable giống hệt được chấm hòa khi bốn tiêu chí đầu vào bằng nhau. Khi chạy thật, đo riêng biến động thời gian do lịch CPU và ghi lại chênh lệch nếu có.
- **Qua cửa khi** phát lại một trận từ manifest có thể xác định executable, slot, map, ngân sách và luật chấm, đồng thời cả VN và JP vượt các ca kiểm thử giao thức và phá hòa.

## 3. Mục 1 — Decoder, neo tiếp xăng và deadline chung

### 3.1. C1.1 — Điểm gặp giữa chặng

Trong [`solver.rs`](../../../rust_v2/src/solver.rs), dựng ứng viên gặp từ đầu đoạn đã đi được và phần prefix của chặng đầu thiếu xăng. Với mỗi đường ứng viên, tính từng bước bằng chính chi phí và hướng sẽ phát ra. Chỉ xét ô mà patrol tới được bằng lượng xăng hiện có và tanker có thể cùng ô tại bước mô phỏng hợp lệ. Kiểm tra phần đường sau điểm gặp bằng lượng xăng nạp đầy và số bước còn lại. Dùng vùng làm việc tái sử dụng có sức chứa theo giới hạn hành động đã hỗ trợ, tránh cắt ngầm ở 128 và cấp phát lại trong vòng lặp nóng.

Ứng viên gặp ghi rõ ô, bước, tanker và đường patrol phát trước/sau điểm gặp. Chỉ cập nhật chỉ số quán đã ghé, xăng và `actual_refuel` khi khớp với phần hành động thật sự phát ra. Nếu không tìm được điểm gặp hoặc không thể phát đủ hành động, giữ prefix hợp lệ và để phần còn lại cho nhánh fallback. Simulator giữ quyền quyết định cuối. Dùng strict trace có vị trí và nhiên liệu từng bước để đối chiếu ca fixture và phương án được chọn. Vòng ALNS tiếp tục dùng simulator nhanh để chấm ứng viên.

**Bài kiểm chứng** gồm chặng 7 bước, patrol chỉ đủ xăng đi 4 bước nhưng được tanker đón ở bước 3, một đối chứng tanker tới muộn đến mức không còn đồng vị trí hợp lệ, và quỹ đạo trên 128 lượt di chuyển trong ngày 255 bước. Bổ sung ca cả hai xe cùng ô ở bước 0, đến cùng ô ở bước dương và gặp trong ngày có đường tắc. Xác nhận không nạp ở bước 0, nạp đúng lần cùng ô được tính và xăng cuối khớp strict trace. Ca chính phải ghé được quán ở cuối chặng và vượt điểm phương án cũ nếu quán đó chứa chain mới.

### 3.2. C1.2 và C1.4 — Tồn kho và bất biến `mid_refuel`

Rollout ngày sau dùng `cfg.spot_stock` là sức chứa đầu ngày. `end_spot_stocks` trong trace chỉ mô tả ngày vừa chạy. Vị trí, xăng, chain toàn trận và giao thông tiếp tục qua ngày theo luật. Dùng ca hai ngày có một quán sức chứa 1, patrol ăn hết ngày 1 và đỗ tại quán. Ngày 2 phải có 1 phần và patrol thu được phần đó tại bước hợp lệ.

Mốc `-1` là vắng, `0` là trước điểm đầu tiên và `r > 0` neo vào lần ghé ở `route[r-1]`. Chèn và đảo giữ đúng lần ghé bằng phép đổi chỉ số. Khi xóa hoặc thay chính điểm neo thì hủy mốc, trừ khi toán tử yêu cầu đổi lịch tiếp xăng một cách tường minh. Khi chuyển cả đoạn giữa hai patrol, mốc của điểm bị chuyển rời route cũ bị hủy, route nhận giữ các mốc sẵn có và có thể xin lịch mới qua toán tử tiếp xăng. Sau mỗi thao tác, sắp thứ tự mốc, bỏ trùng và kiểm tra biên độ dài. Kiểm thử chèn ngay trước/sau điểm neo, đảo đoạn có hai mốc, xóa chính điểm neo, `0`, route rỗng và độ dài tối đa biểu diễn được. Kiểm thử riêng Op 9 khi patrol nguồn không phải agent `0` và route đang sát sức chứa.

### 3.3. Deadline và fallback

Live runner tại [`http_client.rs`](../../../rust_v2/src/http_client.rs) phân biệt hạn tính toán và hạn gửi bài. Dùng một `Instant` tuyệt đối cho phần tối ưu trong ngày. Các pha seeding bổ sung, representation/APSP, tìm kiếm, ghép cột, hậu xử lý và lookahead chỉ nhận phần thời gian còn lại. Tránh các mức tối thiểu ép chạy pha tùy chọn khi thời gian đã cạn. Chia hoặc bỏ qua công việc không thể dừng giữa chừng theo chi phí đo trên máy chạy. Dành biên cho strict validation, mã hóa và gửi bài theo số đo p99 và dao động khi nhiều tiến trình cạnh tranh CPU.

Luôn giữ một phương án đã kiểm tra, với `WAIT` làm fallback cuối. Nếu đang thi và đã có revision hợp lệ, chỉ cập nhật khi phương án mới tốt hơn và còn thời gian gửi. Theo dõi thời điểm chốt lời giải, lúc bắt đầu gửi và lúc server nhận để phân biệt lỗi tính toán với lỗi đường truyền. Khi thử nghiệm lỗi mạng hoặc worker mất kết nối, phương án dự phòng phải đi được qua giao thức bình thường.

**Qua cửa mục 1 khi** toàn bộ fixture đạt, full regression Rust đạt và các trận loopback VN/JP dưới tải đạt 0 phương án nộp sai, 0 ngày lỡ hạn, 0 mismatch vị trí/xăng. Báo p95/p99 và biên deadline nhỏ nhất, kể cả ngày solver hạ xuống fallback.

## 4. Mục 2 — Toán tử ALNS và đo bộ lọc ở chế độ quan sát

Sửa dispatch để mỗi lượt gắn nhãn đúng toán tử thực thi. Khi toán tử không khả dụng, bỏ lượt hoặc lấy lại mẫu theo danh sách được phép. Ghi rõ lý do để phân biệt hết nước đi với lỗi decoder. Nếu dùng trọng số theo epoch, tính số lần thử, số ứng viên hợp lệ, số lần cải thiện và số lần được chấp nhận theo toán tử thực thi. Thử trọng số theo epoch tách khỏi bản vá dispatch. Mọi biến thể cùng chạy dưới deadline từ mục 1.

Thử C1.3 như một thay đổi độc lập. Với nghiệm lập kỷ lục, lưu các quán hậu xử lý **thực sự đạt tới** dưới dạng chuỗi ghé và dựng lại mốc tiếp xăng theo bất biến C1.4. Cho decoder chạy lại để kiểm tra tính hợp lệ và so điểm. Giữ cặp trạng thái/kế hoạch đã kiểm chứng nếu bản ghi ngược làm đổi lịch tanker hoặc giảm điểm. Thử giữ một quán chưa đạt ở đuôi SA riêng nếu replay cho thấy normalization hiện tại cản đường tới nghiệm tốt.

`optimistic_obj` hoạt động ở chế độ đo. Dùng cùng ngưỡng chấp nhận của lượt ALNS, vẫn chấm bằng `simulate_internal_fast` với `strict = true` và ghi số lần điểm ước lượng thấp hơn điểm thực, số ứng viên giả sử bị loại nhưng đáng lẽ được chấp nhận, và số kỷ lục có nguy cơ bị lọt. Thêm ca refuel tự động mà xăng nội bộ của decoder chưa phản ánh. Chỉ đề xuất bật lọc thật trong thay đổi sau khi có cận trên bao phủ các thành phần điểm và kết quả A/B xác nhận lợi ích.

**Qua cửa khi** test ép toán tử không khả dụng và kiểm tra bảng ghi công đạt, `shadow` giữ nguyên quyết định tìm kiếm với cùng đầu vào và luồng RNG trong replay tất định, và từng thay đổi heuristic cho kết quả đủ tốt qua cổng A/B. Báo `total_iters` và thời gian từng pha để giải thích kết quả.

## 5. Mục 3 — Lịch tanker giữa ngày và cuối ngày

Giữa ngày, tái sử dụng ứng viên gặp từ mục 1. Tạo danh sách ngắn có phương án gặp ở điểm neo, gặp dọc đường và vài điểm đường vòng còn đi được bằng xăng cũ. Beam nhỏ chọn thứ tự phục vụ và tanker dựa trên khả năng cứu patrol, lượng trễ, quãng vòng và phần route vẫn thực hiện được. Giữ lịch cũ làm ứng viên đối chứng và rút về lịch đã kiểm tra khi hết thời gian. Bước phát lệnh và strict validation dùng chung với decoder.

Cuối ngày, thử nghiệm riêng trên cấu hình có từ hai tanker. Sinh bảng lịch khả thi cho từng tanker theo tập patrol được phục vụ, sau đó ghép các tập rời nhau. Với hai tanker có thể tính max theo tập con để ghép. Đo riêng chi phí dựng bảng, ghép bảng và strict validation. Mức tối ưu chỉ áp dụng trong các lịch đã sinh. Mọi lịch ghép phải phát được thành hành động và qua mô phỏng chung.

**Bài kiểm chứng** gồm hai tanker phục vụ ba patrol với lời giải tham lam chỉ cứu được hai, một tanker phục vụ hai yêu cầu có cửa sổ hẹp, bắt buộc đổi thứ tự phục vụ, hai tanker tranh cùng một patrol và một ca không có lịch khả thi. Đối chiếu bài toán nhỏ với vét cạn điểm hẹn và thứ tự. Với replay `semi_m4` và nhóm map thiếu xăng, ghi số lần hẹn thành công, số patrol không đủ xăng tiến tới quán nào vào đầu ngày, chain thực tế lấy lại, tổng phần và thời gian theo pha. Chạy thay đổi giữa ngày và cuối ngày riêng trước khi ghép.

**Qua cửa khi** các fixture đạt, strict replay giữ được lịch hợp lệ và A/B trên nhóm map thiếu xăng cải thiện điểm cả trận hoặc giữ điểm với biên deadline tốt hơn. Bộ hồi quy VN và JP vẫn phải đạt cổng chung.

## 6. Hai bộ nghiệm thu và cách ra quyết định

Mỗi thử nghiệm thay một lựa chọn thuật toán mỗi lần. So bản đang được chấp nhận với bản thử nghiệm để quy được nguyên nhân, rồi so bản tích hợp cuối với A đã đóng băng. Dùng cùng map, cấu hình đội, đối thủ, seed nếu hỗ trợ, phần cứng, phiên bản compiler, cờ build, số luồng và ngân sách. Ghi hash snapshot, map và executable, cấu hình GPU/worker, seed, slot, phiên bản giao thức, raw log và JSON. Khởi đầu bằng tối thiểu ba cặp đảo slot cho mỗi case chẩn đoán, rồi dùng ít nhất năm cặp mỗi case giữ kín cho bản dự thi. Lặp nhiều seed trên một map đo độ ổn định. Báo hiệu quả theo map để một map chạy nhiều lượt khỏi lấn át bộ còn lại.

| Bộ | Tập phát triển và hồi quy | Thử nghiệm quyết định |
| --- | --- | --- |
| VN | `Q1–Q5` bắt hồi quy. `Q01`, `Q18` kiểm tra ngày dài, ngày ngắn xen kẽ và giao thông. Ghi riêng `Q3/Q5` vì dữ liệu cũ cho thấy đủ chain theo ngày vẫn thua ở tổng phần. | Scrim theo số đội của cấu hình VN và map giữ kín. Đo tổng phần và thời gian ở những trận hòa hai tiêu chí chain. |
| JP | `final_m1`, `semi_m4`, `r1_m3` phục vụ chẩn đoán. Chạy bộ map JP đầy đủ để đối chiếu lịch sử. Báo thiếu hụt chain theo ngày và thứ hạng tham chiếu riêng với điểm đấu thật. | Scrim dùng số đội và deadline tương ứng từng cấu hình JP. Đo kết quả trên map giữ kín. Theo dõi các ca bỏ sót chain còn tiếp cận được và các ca thiếu xăng. |

Đăng ký trước danh sách map và seed giữ kín. Các map đã dùng điều chỉnh tham số chỉ phục vụ phát triển hoặc hồi quy. Với map thi không công bố, dùng bộ do người giữ đề hoặc người khác chọn trước và chỉ mở ở lượt nghiệm thu. Đo thuật toán ở 80, 250 và 1.000 ms/ngày, rồi chạy theo thời lượng ngày của từng giải trên máy dự thi. Cổng bắt buộc của bản dự thi là 0 ngày nộp sai/trễ, 0 mismatch với server và không giảm median `unique_chains` so với A trên bất kỳ map hồi quy đã chốt. Các bài chủ động gửi payload sai hoặc ngắt client dùng để kiểm tra xử lý lỗi riêng. Với thay đổi luật hoặc fallback, so cả độ đúng của fixture và mức hồi quy điểm. Với thay đổi heuristic, yêu cầu lợi ích lặp lại được theo thứ tự điểm chính thức hoặc biên deadline tốt hơn khi giữ điểm.

Báo thắng/hòa/thua từng trận, tiêu chí quyết định, p95/p99 thời gian tính, biên thời gian lúc nộp, số ngày dùng fallback và ngày lỗi. Bản thử nghiệm chỉ được gọi là ứng viên tranh chức vô địch khi có nhiều thắng hơn thua trước A và có kết quả thắng trước các bot đối chứng mạnh trong cả hai bộ nghiệm thu. Nếu hiện chỉ có bot seeder hoặc bản sao cùng executable, báo đúng mức đã kiểm chứng và giữ mốc scrim với đối thủ mạnh ở trạng thái chưa đạt.
