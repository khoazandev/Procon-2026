# 🍜 Giải thích từng bước cách chạy thuật toán HEXUDON (`rust_v2/`)

Để dễ hình dung, bạn cứ tưởng tượng bộ giải **HEXUDON** trong [`rust_v2/`](../rust_v2/src/lib.rs) giống như một **đội điều phối giao hàng gồm tối đa 8 xe** chạy đua nhiều ngày trên bản đồ hình tổ ong (lưới lục giác `even-r`):
- **Xe Patrol (Tuần tra):** chuyên chạy đi hốt mì udon ở các quán. Mỗi ngày mỗi xe chỉ lấy tối đa 1 phần ở một quán cụ thể, sang ngày mới kho quán đầy lại.
- **Xe Tanker (Tiếp xăng):** không hốt mì, chỉ chạy theo đứng cùng ô với Patrol vào cuối bước để bơm đầy lại bình xăng.
- **Mục tiêu chấm điểm** theo đúng thứ tự ưu tiên:
  1. Nhiều thương hiệu/chuỗi khác nhau nhất trong **cả trận** (`unique_chains`).
  2. Tổng số chuỗi khác nhau cộng dồn **mỗi ngày** (`daily_chains`).
  3. Tổng số tô **udon** (`total_udons`).
  4. Thời gian nộp bài nhanh nhất.

Cái khó nhất của bài toán là: **xăng không tự hồi qua ngày mới**, còn **đường nhựa có thể bị đông/tắc** dựa trên số lượt xe của *tất cả các đội* đi qua trong 2 ngày liên tiếp (`stays` hôm qua + hôm nay chia cho số đội). Nên hôm nay đi hăng quá có khi… ngày mai hết xăng hoặc kẹt cứng cả bản đồ!

---

## Sơ đồ luồng chạy tổng thể

```text
[Trước Ngày 1] Chọn vai trò Patrol / Tanker (roles.rs)
      │
      ▼
[Mỗi Ngày Mới] (http_client.rs)
  ├── Pha 1 (< 5ms): Seeder Blitz tạo phương án an toàn → NỘP GIỮ CHỖ NGAY (chế độ Live)
  └── Pha 2 (chạy song song tới sát deadline): Bộ giải chính solve_day_matheuristic (solver.rs)
        ├── Bước 1: Tạo 3 hạt giống chiến thuật (Blitz / Balanced / Eco)
        ├── Bước 2: Mô phỏng đám đông (GPU/CPU) + Đồ thị Pareto + Bảng khoảng cách 5 chế độ
        ├── Bước 3: Wave 1 — Tìm kiếm đa đảo ALNS / Simulated Annealing + Bộ giải mã 4 tầng
        ├── Bước 4: (Nếu vẫn sót chuỗi) Held-Karp Bitmask-TSP VRP chia cụm giải chính xác
        ├── Bước 5: Chokudai Beam Search đẻ thêm cột lộ trình + Ghép tổ hợp Exact Set-Packing
        ├── Bước 6: Wave 2 — Cứu nốt chuỗi sót (Rescue) hoặc Mài sâu lấy thêm udon (Refine)
        ├── Bước 7: Polish — Vét đuôi, né tắc đường cho ngày mai, tận dụng xăng miễn phí
        └── Bước 8: Kiểm duyệt chuẩn 100% + Nhìn trước ngày mai (Lookahead) → NỘP ĐÈ BẢN XỊN NHẤT
```

---

## Bước 0: Trước khi vào Ngày 1 — Chia vai "ai đi hốt mì, ai đi chở xăng"
*Code:* [`allocate_fleet_roles`](../rust_v2/src/roles.rs#L324-L470), [`compute_k_median_tanker_sets`](../rust_v2/src/roles.rs#L49-L312)

Vừa nhận `config` bản đồ đầu trận là máy phải chốt ngay danh sách xe nào làm Patrol, xe nào làm Tanker (vì cả trận chỉ chọn 1 lần, không đổi giữa chừng được). Thuật toán làm 3 việc:
1. **Kiểm tra xem có cần Tanker không:** Nếu chỉ có 1 xe hoặc bình xăng quá to (`fuel_limit >= 2 * tổng số bước cả trận`) thì thôi, cho 100% xe làm Patrol hốt mì cho sướng.
2. **Tìm vị trí đặt Tanker tối ưu (`k-median`):** Vì tối đa chỉ có 8 xe (`<= 2^8 = 256` tổ hợp), máy duyệt vét cạn các phương án chọn `r = 0, 1, 2` (hoặc tối đa `3` nếu đội từ 7 xe trở lên và bình xăng hẹp) xe làm Tanker. Tiêu chí là: xe làm Tanker phải đứng ở vị trí "trung tâm giao thông" dễ chạy tới tiếp xăng cho các quán/xe khác, nhưng *không được* cướp mất xe đang đứng gần cụm chuỗi ngon để Patrol vẫn gom đẹp ngay Ngày 1.
3. **Chạy thử cả trận giả lập (Multi-day Rollout):** Với vài ứng viên chia vai sáng giá nhất, nó chia luồng CPU chạy mô phỏng thử nguyên cả trận từ ngày 1 đến ngày cuối (nếu từ 6 đội trở lên còn chạy thêm mô phỏng kẹt xe đám đông trước). Đội hình nào cho tổng điểm cả trận cao nhất thì chốt gửi lên server!

---

## Trong mỗi Ngày: Chiến thuật "Nộp giữ chỗ trước, cày bài xịn đè sau"
*Code:* [`run_live_match_with_cluster`](../rust_v2/src/http_client.rs#L1100-L1526)

Khi server mở ngày mới, bộ đếm ngược bắt đầu chạy. Nếu ngồi tính kỹ quá rồi mạng lag không nộp kịp là ăn 0 điểm ngay! Nên khi đánh `Live`:
- **Pha 1 (< 5 ms — Khóa an toàn):** Máy chạy siêu tốc [`seed_day_fast`](../rust_v2/src/seeder.rs#L909-L964) chế độ `Blitz`, kiểm tra lại bằng bộ mô phỏng chuẩn [`simulate_day_trace`](../rust_v2/src/sim.rs#L313) (lỡ không hợp lệ thì dùng `make_emergency_wait_plan` đứng im tại chỗ). Nó **submit ngay lập tức** phương án này lên server để chắc chắn có điểm và chốt được mốc thời gian sớm.
- **Pha 2 (Song song ngay lúc đó):** Trong lúc chờ mạng xác nhận Pha 1, một luồng khác đã lao vào chạy bộ giải chính [`solve_day_matheuristic`](../rust_v2/src/solver.rs#L8290-L10567) đến sát deadline (chừa khoảng dự phòng `margin_sec`). Khi Pha 2 tính ra phương án điểm cao hơn Pha 1 → máy tự động **submit đè** lên server!

---

## Chi tiết bên trong Bộ Giải Chính mỗi ngày (`solve_day_matheuristic`)

### Bước 1: Đẻ 3 "hạt giống" làm vốn ban đầu (Seeds)
*Code:* [`seed_day_fast`](../rust_v2/src/seeder.rs#L909-L964), gọi tại [`solver.rs`](../rust_v2/src/solver.rs#L8353-L8416)

Máy chạy song song 3 luồng tạo ngay 3 phương án khởi đầu theo 3 triết lý:
- **Blitz (Đánh nhanh):** Cứ đường ít bước nhất mà phi để hốt càng nhiều chuỗi mới càng tốt.
- **Balanced (Cân bằng):** Vừa tính bước, vừa nhìn xăng, vừa né nhẹ đường có nguy cơ tắc.
- **Eco (Tiết kiệm):** Ưu tiên đường tốn ít xăng nhất (né đường nhựa/núi khi không cần thiết).

Cách Seeder chạy rất đơn giản: xe nào đang đứng sẵn trên ô có quán thì hốt luôn (`0` bước, `0` xăng); sau đó cứ tìm các quán thuộc **chuỗi chưa ai lấy** rồi nhét vào chỗ tốn ít bước phát sinh nhất trên hành trình các Patrol; cuối cùng sắp lịch cho Tanker ra tiếp xăng (kể cả gom vào cuối ngày bằng [`dfs_seed_eod_sweep`](../rust_v2/src/seeder.rs#L887)).
Xong bước này mình có sẵn `warm1` (`Blitz`) và `warm2` (`Balanced`) làm mồi cho bước tìm kiếm lớn. (Nếu đánh Solo 1 mình và có lộ trình hôm qua, máy còn thử đảo ngược lộ trình hôm qua kiểu con lắc để làm thêm mồi).

---

### Bước 2: "Soi bản đồ & tính đường sẵn" — Mô phỏng đám đông, đồ thị Pareto và APSP 5 chế độ
*Code:* [`gpu_mc.rs`](../rust_v2/src/gpu_mc.rs#L1561-L1664), [`repr.rs`](../rust_v2/src/repr.rs#L465-L531), [`grid.rs`](../rust_v2/src/grid.rs#L223-L262), [`solver.rs`](../rust_v2/src/solver.rs#L8443-L8518)

Thay vì cứ chạy mò rồi mới biết tắc đường hay hết xăng, bộ giải bỏ khoảng chục mili-giây đầu để dựng sẵn toàn bộ "hạ tầng dữ liệu" cho ngày hôm nay:

1. **Mô phỏng đám đông bằng GPU / AVX2 (`run_crowd_monte_carlo`):**
   Nếu trận có từ `6` đội trở lên (`players >= 6`), máy lấy vị trí đối thủ hiện tại + độ hấp dẫn của các quán, đẩy lên card đồ họa (OpenCL GPU chạy **2.048 kịch bản**, hoặc fallback về CPU AVX2 chạy **256 kịch bản**) để mô phỏng xem đám đông đối thủ hôm nay có xu hướng ùa qua những ô đường nào. Từ đó nó gắn một khoản phạt nhẹ `road_pen` lên các đoạn đường dễ tắc (nhất là để cứu ngày mai).
2. **Dựng bản đồ nhận thức 3 lớp (`DayRepresentation::build`):**
   - `CrowdFlowField`: lưu các kịch bản lưu lượng đường.
   - `IslandBridgePotential`: gom các quán thành cụm ("đảo") và chấm điểm "cầu nối" cho từng quán để biết quán nào là nút giao chiến lược (`spot_bonus`).
   - `MacroParetoGraph`: giữa các điểm nút quan trọng (quán, vị trí xe, điểm tiếp xăng), nó chạy tìm đường đa nhãn và giữ lại **nhiều đường đi không bị trội hơn nhau** (ví dụ: đường A đi hết 4 bước nhưng tốn 4 xăng, đường B đi 5 bước nhưng chỉ tốn 2 xăng — giữ cả 2 để lát nữa chọn tùy tình huống).
3. **Tính sẵn bảng đường đi ngắn nhất mọi cặp điểm (APSP) với 5 chế độ (`sssp_edge_weight`):**
   Dùng tới 16 luồng chạy Dijkstra tính sẵn khoảng cách & hướng đi đầu tiên giữa mọi điểm quan trọng theo 5 "tính cách" di chuyển:
   - **Mode `0`:** Cắm đầu đi **nhanh nhất** (ít bước nhất).
   - **Mode `1`:** **Tiết kiệm xăng tối đa** (`fuel_cost` bị nhân hệ số `1_000_000`).
   - **Mode `2`:** Dành riêng cho **Tanker** (nhanh + né đoạn đường tắc nặng).
   - **Mode `3`:** **Cân bằng** bước và xăng.
   - **Mode `4`:** Tiết kiệm xăng gắt + **né mạnh đường nhựa** (dùng cho bản đồ ít đội / đường dễ kẹt `fragile_roads`).
   - *(Lưu ý: nếu chạy chế độ cụm 2 máy `--cluster-bind`, ngay lúc này máy chính [`ClusterCommander`](../rust_v2/src/cluster.rs#L887-L952) cũng bắn dữ liệu sang máy phụ để 2 máy cày song song).*

Nhờ bảng tra sẵn này, lát nữa thuật toán có thử vài trăm nghìn phương án thì tra khoảng cách chỉ tốn **O(1)**!

---

### Bước 3: "Trái tim" tìm kiếm — Wave 1 Multi-Island ALNS / Simulated Annealing
*Code:* [`solve_day_core_ext`](../rust_v2/src/solver.rs#L7621-L8113), [`mutate_candidate`](../rust_v2/src/solver.rs#L6207-L7065), [`decode_and_score`](../rust_v2/src/solver.rs#L3296-L4048)

#### A. Cách nén bài toán siêu gọn (`CandidateState`)
Thuật toán **không** đi tối ưu từng bước `đi hướng 0, hướng 3, đứng chờ 2s` vì rất dễ gãy dây chuyền. Thay vào đó, một lời giải trong đầu nó chỉ gồm đúng 2 thứ cho mỗi xe Patrol:
- Thứ tự các quán xe đó sẽ ghé (`route[aid]`).
- Tối đa 2 dấu mốc dọc đường cần gọi Tanker ra tiếp xăng (`mid_refuel[aid][0..2]`).

Còn việc đi đường nào, chọn Mode nhanh hay tiết kiệm xăng, Tanker ra đón ở ô nào, đứng đợi mấy giây → giao hết cho **Bộ giải mã 4 tầng (`decode_and_score`)**:
1. **Tầng 1–2 (Nửa đầu & Hẹn tiếp xăng 2 đợt):** Chia hành trình Patrol theo các mốc `mid_refuel`. Với mỗi đoạn, `run_pareto_chain` tự chọn Mode đi (nhanh/tiết kiệm/cân bằng) sao cho vừa kịp giờ vừa đủ xăng. Còn đội Tanker tự tính thứ tự đi tiếp xăng (nếu có 1 Tanker và 2–4 yêu cầu, nó vét sạch tối đa `4! = 24` hoán vị để sắp lịch chuẩn giờ nhất, thậm chí chạy tới **cắt mặt giữa đường** `find_patrol_intercept` để Patrol khỏi phải đứng đợi!). Gặp nhau cùng ô xong là xăng đầy lại `fuel_limit`.
2. **Tầng 3 (Đuôi hành trình):** Đầy xăng rồi thì Patrol chạy nốt các quán còn lại.
3. **Tầng 4 (Vét cuối ngày - Scavenger):** Nếu chạy hết bài mà vẫn dư thời gian & xăng:
   - Nếu là **ngày cuối cùng** (`is_last_day`): cho Patrol chạy vơ vét nốt mọi quán gần đó lấy thêm chuỗi/udon.
   - Nếu **chưa phải ngày cuối**: chỉ cho vét nhẹ nếu vẫn giữ xăng trên ngưỡng an toàn (`danger_fuel_line`) và không phá thế đứng đẹp cho ngày mai.

#### B. Cách các "hòn đảo" cày tìm lời giải (ALNS + SA đa luồng)
Máy mở nhiều luồng song song (gọi là các **đảo**). Mỗi đảo chạy ở một mức **nhiệt độ SA khác nhau** (đảo nóng chuyên nhảy cóc thoát bẫy cục bộ, đảo mát chuyên mài chi tiết).

Mỗi vòng lặp, thuật toán bốc ngẫu nhiên (theo điểm uy tín thích nghi) một trong **10 phép biến đổi (`Op 0` → `Op 9`)**:
- **Op 0 / Op 1:** Chèn thêm 1 quán (thường chọn quán gần) vào chỗ rẻ nhất / hoặc xóa bớt 1 quán.
- **Op 2:** Đảo ngược hoặc xoay vòng một đoạn quán trên đường đi của 1 xe (2-opt / Or-opt).
- **Op 3 / Op 4:** Bốc 1 quán từ xe này chuyển sang xe khác / hoặc đổi chéo 2 quán giữa 2 xe.
- **Op 5 (Săn chuỗi sót + Đẩy dây chuyền):** Chuyên tìm các quán thuộc **chuỗi chưa ai gom** để nhét vào xe hợp nhất; nếu xe đó đầy giờ rồi thì lấy 1 quán đang trùng chuỗi ra thay, hoặc đá văng 1 quán sang xe khác theo kiểu *Ejection Chain*.
- **Op 6 (Đổi đuôi):** Cắt ngang hành trình 2 xe rồi tráo phần đuôi cho nhau.
- **Op 7 (Bơm xăng + Nhét thêm quán):** Thêm/xóa/dời điểm hẹn tiếp xăng (`mid_refuel`), rồi nhân cơ hội bình xăng vừa đầy, nhét liền 2–4 quán mới vào hành trình!
- **Op 8 (Phá theo vùng & Sửa theo Regret-2):** Chọn 1 khu vực (ưu tiên quanh chuỗi đang bị bỏ sót), xóa sạch 2–6 quán gần đó, rồi lắp lại theo nguyên tắc **Regret-2** (quán nào mà chênh lệch giữa "chỗ lắp tốt nhất" và "chỗ lắp tốt nhì" càng lớn thì phải ưu tiên giữ chỗ cho nó trước!).
- **Op 9 (GTSP đổi chi nhánh cùng chuỗi):** Vì một thương hiệu mì có nhiều quán nằm rải rác, Op 9 thử bỏ quán ở góc này rồi nhặt quán *cùng thương hiệu đó* ở góc khác cho xe khác tiện đường hơn, lấy số bước dư ra đi gom thêm chuỗi mới!

Mỗi lần biến đổi xong, máy chạy `decode_and_score` chấm điểm. Nếu phá kỷ lục của đảo, nó chạy thêm "tút tát cục bộ" (`educate_patrol_route` + `rewrite_elite_tail`). Chấp nhận phương án tốt hơn hoặc chấp nhận phương án hơi tệ hơn theo xác suất nhiệt độ SA (`exp(delta / temp)`), đồng thời cộng điểm uy tín cho phép biến đổi vừa giúp tăng điểm.

Các đảo chia sẻ một **kho 16 lời giải tinh hoa đa dạng (`elites`)**. Nếu đảo nào kẹt `36.000` vòng không tiến bộ: đảo lẻ tự reset lại từ đầu, đảo chẵn kéo một lời giải tinh hoa từ kho chung ra phá bằng Op 8 và nung nóng lại (`reheat`). *(Nếu đánh Live mà đã hốt sạch 100% chuỗi trên bản đồ và đứng im đủ lâu không lên nữa, nó kích hoạt **Early Stop** để tiết kiệm thời gian chuyển bước).*

Toàn bộ kết quả ngon nhất của Wave 1 và từng đảo đều được cắt nhỏ thành từng lộ trình đơn lẻ của mỗi xe, ném vào kho **`RoutePool`**.

---

### Bước 4: (Kích hoạt khi Wave 1 vẫn sót chuỗi) — Held-Karp Bitmask-TSP VRP
*Code:* [`run_held_karp_vrp_pack_ex`](../rust_v2/src/hk_vrp.rs#L4129-L4268), gọi tại [`solver.rs`](../rust_v2/src/solver.rs#L8757-L8831)

Nếu kết thúc Wave 1 mà đội mình vẫn chưa gom đủ 100% số chuỗi đang có hàng (`daily_chains < active_chain_ceiling`) và có từ 2 Patrol trở lên:
- Đôi khi ALNS mò ngẫu nhiên trên thứ tự quán bị kẹt ở những bản đồ siêu hẹp thời gian (`day_steps <= 68`).
- Lúc này thuật toán gọi "vũ khí hạng nặng" **Held-Karp VRP**: nó tối ưu trực tiếp trên **phép chia tập chuỗi cho từng xe**, và với mỗi xe nó giải **chính xác 100% bài toán người du lịch mở (Open-TSP) bằng Quy hoạch động Bitmask (Held-Karp)**!
- Phương án cứu hộ tìm được lại tiếp tục được giải mã, kiểm tra chuẩn và nạp vào `RoutePool`.

---

### Bước 5: Sinh thêm lộ trình bằng Chokudai Beam & Ghép tổ hợp chính xác (Stitcher)
*Code:* [`beam.rs`](../rust_v2/src/beam.rs#L234), [`ExactSetPackingStitcher`](../rust_v2/src/pool.rs#L1013-L1193), gọi tại [`solver.rs`](../rust_v2/src/solver.rs#L8833-L9198)

Ý tưởng bước này rất giống trò xếp hình: có khi ở phương án A thì xe 1 đi cực hay còn xe 2 đi hơi dở; ở phương án B thì xe 2 đi cực hay còn xe 1 đi dở — vậy sao không **cắt xe 1 của A ghép với xe 2 của B**?

1. **Chokudai Beam Search (`beam.rs`):** Dựa trên đồ thị `MacroParetoGraph` và bảng thưởng cho những chuỗi đang bị bỏ sót (`dual_bonus`), máy chạy tìm kiếm tia nhiều tầng song song cho từng xe để đẻ thêm hàng loạt lộ trình đơn lẻ mới toanh nạp vào `RoutePool`. (Sau Wave 2, nếu vẫn còn chuỗi chưa ai chạm tới, nó còn ép chạy [`seed_uncovered_chain_columns_until`](../rust_v2/src/solver.rs#L9145-L9157) để đẻ riêng các lộ trình đi hốt đúng những chuỗi đó).
2. *(Nếu có dùng cụm 2 máy: lúc này cũng thu gom hết cột kết quả từ máy phụ Worker về chung một `RoutePool`).*
3. **Bộ ghép tập chính xác `ExactSetPackingStitcher` (`pool.rs`):**
   - Chọn ra đúng **1 lộ trình (column) cho mỗi Patrol** từ `RoutePool` sao cho hợp lại phủ được nhiều chuỗi và nhiều udon nhất (dùng phép toán bit 256-bit tăng tốc **AVX2** để gộp bitmask siêu nhanh).
   - Quan trọng: nó chạy hàm [`find_tanker_schedule`](../rust_v2/src/pool.rs#L1164-L1193) (tìm kiếm DFS) để kiểm tra xem **đội Tanker có kịp chạy đi tiếp xăng cho toàn bộ các cột vừa ghép không**. Khớp được lịch Tanker thì mới biến thành ứng viên `FlatPlan` mới!

*(Trong code thực tế của [`solve_day_matheuristic`](../rust_v2/src/solver.rs#L8833-L9198), Beam Search chạy ngay sau HK-VRP, rồi đến Wave 2, sau đó mới gom cột từ Worker + ép cột chuỗi thiếu + chạy `ExactSetPackingStitcher`).*

---

### Bước 6: Wave 2 — "Cứu viện" hoặc "Mài sâu"
*Code:* [`solver.rs`](../rust_v2/src/solver.rs#L8896-L9069)

Tùy xem Wave 1 làm ăn ra sao mà Wave 2 chọn 1 trong 2 hướng:
- **Trường hợp 1 (Wave 1 vẫn sót chuỗi):** Chuyển sang chế độ **Chain Rescue**. Máy tạo thêm 2 hạt giống mới tập trung đánh vào các chuỗi bị sót, bật `rescue_priority_mask` (thưởng thêm điểm trong hàm đánh giá để khuyến khích đảo các pha đổi 1-lấy-1 hướng về chuỗi đang thiếu, mà không làm sụt tổng chuỗi ngày), rồi chạy lại ALNS/SA đa đảo lần nữa.
- **Trường hợp 2 (Wave 1 đã hốt đủ chuỗi và chưa early-stop):** Chuyển sang chế độ **Exploitation Refinement** — lấy lời giải tốt nhất của Wave 1 chạy tiếp với nhiệt độ cực thấp (`temp_scale = 0.08`) để mài sâu lấy thêm tô udon lẻ, bớt xăng tiêu thụ và làm đẹp cuối ngày.

---

### Bước 7: Hậu xử lý & Tăng tốc cuối ngày (Polish & Free-Fuel Boost)
*Code:* [`polish_and_boost_day_with_pool`](../rust_v2/src/polish.rs#L4955-L5201), [`stage2_free_fuel_boost`](../rust_v2/src/polish.rs#L4491-L4580)

Lúc này trong tay đã có các `FlatPlan` thô ứng viên tốt nhất từ tất cả các bước trên (`raw_plans`). Bộ **Polish** đem toàn bộ đi "spa" song song trên các luồng:
1. **`upgrade_tanker_sweep_and_chase`:** Vào cuối ngày nếu Tanker đứng chơi rảnh rỗi, cho nó chạy đi nạp đầy bình cho càng nhiều Patrol càng tốt (chuẩn bị xăng cho ngày mai!), hoặc chỉnh Tanker chạy đón đầu Patrol để giảm thời gian chờ.
2. **`scavenge_patrol_tails`:** Soi xem Patrol nào về đích sớm còn dư vài bước + chút xăng thì nhặt thêm 1 quán gần đó.
3. **`decongest_roads_for_tomorrow`:** Nếu chưa phải ngày cuối, kiểm tra xem cuối ngày xe có đang đứng lì trên ô đường nhựa không (đứng chờ trên đường bị tính `stays` tăng nguy cơ tắc đường ngày mai!) hoặc đi qua đường sắp tắc — nếu nhích sang ô đồng bằng/núi bên cạnh mà không mất điểm thì chỉnh luôn để **bảo vệ đường cho ngày mai**.
4. **`stage2_free_fuel_boost`:** Soi trong trace mô phỏng xem có thời điểm nào Patrol và Tanker đứng trùng ô (tức là Patrol chắc chắn được đổ đầy bình miễn phí tại chỗ đó), cắt đoạn đường phía sau ra và tối ưu thêm quán mới nhờ bình xăng đầy đó!

---

### Bước 8: Kiểm duyệt chuẩn, Repair (nếu cần) & "Nhìn trước ngày mai" (Lookahead)
*Code:* [`solver.rs`](../rust_v2/src/solver.rs#L9218-L10567)

Đây là chốt chặn cuối cùng trước khi nộp bài:
1. **Giám khảo tuyệt đối:** Mọi ứng viên sau khi polish đều phải chạy qua [`simulate_day_trace(..., true)`](../rust_v2/src/sim.rs#L313) (luật khớp 100% server) và chấm điểm chuẩn [`canonical_plan_score`](../rust_v2/src/polish.rs#L292). Sai 1 bước hay âm 1 xăng là loại thẳng.
2. **Solo Repair (nếu chơi solo 1 mình mà vẫn thiếu chuỗi):** Thử `repair_solo_coverage` và bồi thêm 1 lượt Held-Karp VRP nữa từ phương án tốt nhất hiện tại.
3. **Nhìn trước ngày mai (Lookahead) — Điểm ăn tiền ở map nhiều ngày:**
   - **Nếu chơi Solo (`players == 1`)** và ngày mai là ngày căng thẳng: máy không chỉ chọn phương án cao điểm nhất *hôm nay*, mà còn tạo thêm các biến thể đổi điểm dừng cuối ngày (**Endpoint-Anchored Open-TSP** và `solo_terminal_variants`) sao cho Patrol **tản đều ra các góc bản đồ**, đứng gần các cụm quán xa, giữ xăng ổn, ít làm tắc đường. Sau đó nó **chạy thử luôn kịch bản ngày mai** (bằng Seeder + `eval_next_day_hk_feasibility`) để chọn phương án hôm nay nào giúp *ngày mai cũng gom sạch*!
   - **Nếu chơi Đông đội (`players > 1`)** và chưa phải ngày cuối: nó chạy [`apply_crowd_fast_rollout_stage`](../rust_v2/src/solver.rs#L10571), cộng dồn lưu lượng đường hôm qua + hôm nay + dự đoán đối thủ để chấm xem trong nhóm ứng viên top ngang điểm nhau, phương án nào ít gây tắc đường ngày mai nhất.
4. **Chốt hạ:** Đổi `best_plan` thành JSON ([`encode_wire_plan`](../rust_v2/src/wire.rs#L432)) gửi lên server, ghi nhớ lại các chuỗi đã lấy trong trận (`match_collected_chains`) và số lượt `stays` trên từng ô đường hôm nay, rồi sẵn sàng sang ngày tiếp theo!
