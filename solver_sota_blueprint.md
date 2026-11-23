# Tài Liệu Thiết Kế Kỹ Thuật: Nâng Cấp Solver Lên Chuẩn State-of-the-Art (SOTA)

**Phạm vi áp dụng:** `solver.rs` (cùng các điểm giao tiếp với `sim.rs`, `beam.rs`, `pool.rs`, `polish.rs`)  
**Bản chất bài toán:** Multi-Period Set/Clustered Team Orienteering Problem kết hợp Đồng bộ hóa Trạm Tiếp Nhiên Liệu Di Động (Tanker) và Trò chơi Tắc nghẽn Cửa sổ Trượt 2 Ngày trên Lưới Lục Giác.

## 1. Định Vị Kiến Trúc & Khoảng Cách Tới Trần Lý Thuyết

Kiến trúc hiện tại trong `solver.rs` đã đi đúng hướng của khung **Hybrid Adaptive Large Neighborhood Search (HALNS)** — mô hình tích hợp tìm kiếm láng giềng lớn với bài toán đóng gói tập hợp (Set Packing) được ghi nhận là hướng tiếp cận hàng đầu cho họ bài toán Orienteering ([Khảo sát Orienteering Problem 2025](https://arxiv.org/html/2512.16865v1); [Set Team Orienteering Problem - EJOR 2025](https://ideas.repec.org/a/eee/ejores/v321y2025i1p75-87.html)).

Tuy nhiên, để đẩy hiệu năng từ mức ~85–88% hiện tại lên tiệm cận trần lý thuyết (True SOTA), bộ giải cần giải quyết dứt điểm **4 lỗi logic nền tảng** đang làm mất nghiệm hợp lệ và lấp đầy **4 khoảng cách thế hệ giải thuật**:

| Trụ cột tối ưu | Trạng thái hiện tại trong `solver.rs` | Thiết kế đích (True SOTA) | Cơ sở lý thuyết & Thực nghiệm |
| :--- | :--- | :--- | :--- |
| **Độ tin cậy giải mã & Tương lai** | Mảng quỹ đạo cắt cụt ở 128 bước; thiếu nạp xăng khi đón lõng; truyền nhầm `cfg.spot_stock` ở Lookahead | Giải mã chính xác 255+ bước, đồng bộ Lamarckian Stage 4 và trừ tồn kho thực tế sang ngày `d + 1` | Loại bỏ hoàn toàn nghiệm hỏng oan (`sim.valid == 0`) và ảo giác tồn kho ngày mai |
| **Tìm kiếm cục bộ & Chọn chi nhánh GTSP** | Đột biến ngẫu nhiên Simulated Annealing trên `spot_id`; thử đổi chi nhánh ngẫu nhiên qua Op 9 | **Memetic HGS-LNS** kết hợp **Layered Branch DP** (`0.1 µs`) và **2-Opt mảng cộng dồn** sau mỗi bước phá hủy/sửa chữa | [Hybrid Genetic Search - Vidal](https://www.researchgate.net/publication/356580708_Hybrid_genetic_search_for_the_CVRP_Open-source_implementation_and_SWAP_neighborhood) và [AHGSLNS 2024](https://arxiv.org/html/2402.18903v1) vượt ALNS thuần về tốc độ hội tụ lẫn độ ổn định |
| **Đồng bộ hóa Không–Thời gian Tanker** | Patrol đi đường ngắn nhất cố định; Tanker chịu 100% quãng đường vòng; EOD Sweep giải tuần tự từng Tanker | **Shared-Detour Rendezvous Corridor** (Patrol lệch 1–3 ô về trục Tanker) + **Quy hoạch động Bitmask đa Tanker** | [Khảo sát VRP Đồng bộ hóa - Drexl](https://pubsonline.informs.org/doi/10.1287/trsc.1110.0400); [Mobile Depots - Transportation Science](https://pubsonline.informs.org/doi/10.1287/trsc.2020.1034); [Support Vehicles VRPSC 2024](https://arxiv.org/html/2403.03355v1) |
| **Sinh cột & Ghép lộ trình (`RoutePool`)** | Vòng hở một chiều với mặt nạ nhị phân `missed_chains_hint`; ghép cột cuối ngày không xét xung đột Tanker | **Primal–Dual / Lagrangian Pricing** phản hồi giá bóng `π[ch]` liên tục + tái đồng bộ Tanker hậu Set Packing | [Integer Programming Column Generation 2023](https://opus4.kobv.de/opus4-mpc/files/246/s12532-023-00240-w.pdf); [Matheuristics & CG - MDPI](https://www.mdpi.com/1999-4893/14/11/313) |
| **Định giá trạng thái cuối ngày (EOD)** | Hơn 30 hệ số phạt tĩnh tinh chỉnh tay; chỉ chạy Lookahead khi `players == 1` và ngân sách `>= 350ms` | **Scenario-Sampling Fast Rollout ADP** (`2–4ms` đa luồng dùng `seed_day_fast`) cho mọi số lượng người chơi | [Compound Rollout Dynamic Orienteering](https://ideas.repec.org/a/inm/ortrsc/v52y2018i3p691-706.html); [Scen-RH-ALNS 2026](https://arxiv.org/pdf/2601.11010) |

## 2. Lộ Trình Thực Thi Tổng Thể (3 Chặng Độc Lập, Kiểm Chứng Từng Bước)

| Mã hạng mục | Tên công việc cụ thể | Vị trí dòng trong `solver.rs` | Mức ưu tiên | Chi phí cài đặt | Kỳ vọng cải thiện |
| :--- | :--- | :--- | :--- | :--- | :--- |
| **C1.1** | Sửa lỗi cắt cụt `traj_c[128]` và nạp xăng giữa chặng khi Tanker đón lõng | Dòng 932–989, 1072–1121 | **P0** | Thấp | Khôi phục các lộ trình dài 200–255 bước cần tiếp xăng trên đường đi |
| **C1.2** | Sửa lỗi truyền nhầm `&cfg.spot_stock` trong 2-Day Lookahead | Dòng 3413–3445 | **P0** | Rất thấp | Chấm đúng điểm ngày `d + 1` khi các quán khan hiếm đã cạn Udon |
| **C1.3** | Đồng bộ Lamarckian từ Stage 4 ngược về `CandidateState` & nới `canonicalize_state` | Dòng 404–411, 1166–1355, 2858 | **P0** | Trung bình | Triệt tiêu đột biến chèn trùng chuỗi; cho phép SA vượt rào năng lượng |
| **C1.4** | Bảo toàn chỉ số `mid_refuel` khi chèn/xóa/đảo mảng `route` + sửa typo `ab == 0` | Dòng 1705–2380 | **P1** | Thấp | Tránh trượt điểm hẹn Tanker sang quán khác sau đột biến |
| **C1.5** | Chuẩn hóa trọng số ALNS theo chu kỳ 256 vòng, Stagnation theo thời gian & Fast Reject | Dòng 1500–1560, 2678–2910 | **P1** | Trung bình | Tăng **2x–3x** `total_iters`; kích hoạt kho `elites` ở ngân sách 80–250ms |
| **C2.1** | Nhúng bước "Education" **Layered Branch DP** + **Directed 2-Opt `O(1)`** | Cuối `mutate_candidate` & Op 2 | **P1** | Trung bình | Luôn chọn tổ hợp chi nhánh GTSP tối ưu tuyệt đối trong `0.1 µs` |
| **C2.2** | Nâng cấp Op 6 thành **Inter-Route 2-Opt\*** và bổ sung toán tử **SWAP\*** | Dòng 1974–2056, 2164–2206 | **P2** | Trung bình | Gỡ các đường chéo giao cắt giữa hai Patrol lân cận |
| **C2.3** | Thiết kế **Shared-Detour Corridor** & **Bitmask DP Multi-Tanker EOD Sweep** | Dòng 885–1048, 1360–1480 | **P1** | Khá cao | Giải phóng nút thắt khi 1–2 Tanker phải cứu 3–5 Patrol cạn xăng |
| **C2.4** | Bật `prefer_detour`, truyền `t_tk_min` vào DP Pareto & tạo `relay_cells` lưới 2D | Dòng 389–428, 456–607 | **P2** | Thấp | Tiết kiệm xăng chờ đợi vô ích và giảm phạt kẹt đường ngày mai |
| **C3.1** | Khép kín sinh cột bằng **Giá bóng đối ngẫu `π[ch]`** + Tái đồng bộ Tanker khi Stitch | Dòng 3240–3430 (`beam`, `pool`) | **P2** | Khá cao | Sinh cột thay thế để giải phóng Patrol quá tải đang giữ chuỗi hiếm |
| **C3.2** | Mở rộng **Multi-Scenario Fast Rollout** (`2–4ms`) cho mọi chế độ người chơi | Dòng 3340–3535 | **P2** | Trung bình | Định giá chính xác vị trí đỗ cuối ngày dưới kịch bản đám đông thực tế |

## 3. Thiết Kế Chi Tiết Chặng 1: Vá Lỗi Nền Tảng & Bứt Phá Thông Lượng

### 3.1. Sửa lỗi Đón lõng Giữa đường (In-Motion Trajectory Intercept — Hạng mục C1.1)

**Phân tích lỗi gốc:**
1. Tại dòng 936–941, các mảng quỹ đạo `traj_c`, `traj_t`, `traj_b` chỉ cấp phát `128` phần tử (`while sim_c != dst && tlen < 128`), trong khi ngày thi đấu dài tới `255` bước (`MAX_ACT_PER_AGENT`). Khi chặng đi dài hơn 128 bước, biến `tot_b = cum_b` bị dừng cộng dồn sớm ở bước 128. Do đó `post_b = tot_b - traj_b[k]` nhỏ hơn nhiều so với lượng xăng thực sự đốt từ điểm đón tới đích, làm `p_f[aid] = (prob.fuel_limit - best_post_burn).max(0)` ở dòng 1117 bị **thổi phồng sai sự thật**. Sang Stage 3, Patrol tưởng mình còn nhiều xăng nên đi tiếp và chết máy giữa đường trong `simulate_internal_fast` (`sim.valid == 0`).
2. Tại dòng 1074–1088, khi phát hành nước đi thật bằng `append_patrol_moves_tracked`, biến `cf` khởi tạo bằng lượng xăng cũ `p_f[aid]` và chỉ trừ dần chứ **không được đặt lại thành `prob.fuel_limit`** tại thời điểm gặp Tanker `(best_mc, best_meet_t)`. Nếu tổng xăng cả chặng vượt `p_f[aid]` (nhưng nhờ nạp giữa chặng nên thực tế đi được), vòng lặp `append_patrol_moves_tracked` sẽ tự ngắt (`break`) giữa chừng.

**Thiết kế mã sửa chuẩn:**
- Đổi kích thước `traj_c`, `traj_t`, `traj_b` sang `MAX_ACT_PER_AGENT`.
- Bổ sung tham số `intercept: Option<(i32, i32)>` (cặp `(meet_cell, meet_t)`) vào hàm phát hành nước đi để nạp đầy `cur_fuel = prob.fuel_limit` đúng tại bước gặp Tanker:

```rust
#[allow(clippy::too_many_arguments)]
pub(crate) fn append_patrol_moves_with_intercept(
    prob: &SolverProblem,
    aid: usize,
    start_cell: i32,
    target_cell: i32,
    mode: usize,
    intercept: Option<(i32, i32)>,
    intercept_done: &mut bool,
    cur_t: &mut i32,
    cur_fuel: &mut i32,
    kinds: &mut [i32],
    vals: &mut [i32],
    count: &mut usize,
    max_len: usize,
    rem_stock: &mut [i32; MAX_SPOTS],
    agent_vis: &mut [BitMask256; MAX_AGENTS],
    cov_chains: &mut BitMask256,
) -> i32 {
    let mut cur = start_cell;
    while cur != target_cell && *count < max_len {
        if !*intercept_done {
            if let Some((mc, mt)) = intercept {
                if cur == mc && *cur_t == mt {
                    *cur_fuel = prob.fuel_limit;
                    *intercept_done = true;
                }
            }
        }
        let d = prob.p_dir(mode, cur, target_cell);
        if d < 0 {
            break;
        }
        let cu = cur as usize;
        let sc = prob.grid.step_cost[cu] as i32;
        let fc = prob.grid.fuel_cost[cu] as i32;
        let nb = prob.grid.neigh[cu][d as usize];
        if nb < 0 || *cur_t + sc > prob.day_steps || *cur_fuel < fc {
            break;
        }
        if *count == 0 && *cur_t == 0 && sc >= 2 {
            record_spot_visit(prob, cur, aid, rem_stock, agent_vis, cov_chains);
        }
        kinds[*count] = 0;
        vals[*count] = d as i32;
        *count += 1;
        *cur_t += sc;
        *cur_fuel -= fc;
        cur = nb;
        record_spot_visit(prob, cur, aid, rem_stock, agent_vis, cov_chains);
        if !*intercept_done {
            if let Some((mc, mt)) = intercept {
                if cur == mc && *cur_t == mt {
                    *cur_fuel = prob.fuel_limit;
                    *intercept_done = true;
                }
            }
        }
    }
    cur
}
```

- Đồng thời, ở dòng 1114–1123, gán trực tiếp `p_f[aid] = cf` nếu `intercept_done == true` (hoặc đặt `cf = prob.fuel_limit` khi đón tại đích `best_post_burn == 0 && cur == reached_tk`), đảm bảo lượng nhiên liệu mà bộ giải mã theo dõi trùng khớp 100% với bộ mô phỏng `simulate_internal_fast`.

### 3.2. Sửa lỗi Tồn kho Ngày mai trong 2-Day Lookahead (Hạng mục C1.2)

**Phân tích lỗi gốc:**
Tại `solve_day_matheuristic` (dòng 3415, 3427 và 3439), khi mô phỏng ngày `current_day_1idx + 1`, mã nguồn truyền `&cfg.spot_stock` (tồn kho lúc bắt đầu Ngày 1) thay vì tồn kho thực tế còn lại sau ngày hôm nay.

**Thiết kế mã sửa chuẩn:**
Viết hàm tính nhanh tồn kho cuối ngày `next_stocks` từ kế hoạch `pl_d` trên nền `spot_stocks` của ngày hiện tại (hoặc trả trực tiếp `end_stocks: Vec<i32>` trong `SimTraceResult`), sau đó truyền `&next_stocks` vào cả `seed_day_fast` lẫn `SolverProblem::from_config`:

```rust
fn compute_next_day_stocks(
    prob: &SolverProblem,
    today_stocks: &[i32],
    plan: &FlatPlan,
) -> Vec<i32> {
    let mut rem = today_stocks.to_vec();
    let mut vis = [BitMask256::default(); MAX_AGENTS];
    for &aid in &prob.patrol_ids[..prob.num_patrols] {
        vis[aid] = prob.agent_daily_coll[aid];
    }
    // Tái hiện chính xác theo thứ tự bước t = 1..=day_steps (hoặc lấy trực tiếp từ simulate_day_trace)
    // để trừ rem[sp] -= 1 cho mỗi Patrol ghé thăm hợp lệ trong ngày d.
    // Truyền &rem vào seed_day_fast(...) và SolverProblem::from_config(...) ở dòng 3415, 3427, 3439.
    rem
}
```

> **Khuyến nghị tốt nhất:** Trong `crate::sim::SimTraceResult`, thêm trường `pub end_stocks: Vec<i32>` (chỉ copy mảng `rem_stock` dài `num_spots` đã có sẵn ở cuối `simulate_day_trace`). Chi phí bộ nhớ chưa tới 1 KB và không tốn thêm bất kỳ vòng lặp nào.

### 3.3. Đồng bộ hóa Lamarckian Genotype–Phenotype & Cải tiến `canonicalize_state` (Hạng mục C1.3)

**Phân tích lỗi gốc:**
- Trong `decode_and_score`, Stage 4 (dòng 1166–1355) tự động cho Patrol đi vét thêm Udon và đỗ vào quán thuộc chuỗi mới. Các quán thu hoạch thêm ở Stage 4 được cộng điểm vào `metrics.objective`, nhưng không xuất hiện trong `CandidateState.route`. Do đó ở vòng lặp tiếp theo, `mutate_candidate` nhìn vào `src.route` thấy chuỗi đó vẫn trống (`!used_chains.get(ch)`) nên điều xe khác chạy vòng sang ăn trùng, gây lãng phí ngân sách bước đi.
- Ngược lại, `canonicalize_state` (dòng 404–411) lập tức cắt bỏ toàn bộ phần đuôi chưa đi tới (`st.len[aid] = m.reached_len[aid]`) và xóa mốc `mid_refuel` ngay khi một bước trung gian tạm thời làm Tanker tới trễ.

**Thiết kế mã sửa chuẩn:**
1. Bổ sung vào `DecodedMetrics` mảng ghi nhận các quán thực tế đã đi qua (gồm cả Stage 3 lẫn các quán vét thêm ở Stage 4):
   ```rust
   pub struct DecodedMetrics {
       // ... các trường hiện có ...
       pub phenotype_len: [u8; MAX_AGENTS],
       pub phenotype_route: [[i16; MAX_SPOTS]; MAX_AGENTS],
   }
   ```
2. Trong Stage 4, mỗi khi `append_patrol_moves_tracked` đưa Patrol `aid` tới thành công quán mục tiêu `bs` (hoặc `s1`), nếu `phenotype_len[aid] < MAX_SPOTS as u8` và `bs` chưa nằm trong `phenotype_route[aid]`, ghi nối `bs as i16` vào `phenotype_route[aid]`.
3. Phân tách hai chế độ chuẩn hóa trạng thái:
   - **Khi lập kỷ lục mới của Đảo/Toàn cục (`cand_m.objective > island_best_obj`)**: Thực hiện **Lamarckian Write-back** — đồng bộ `cand_st.route` theo `cand_m.phenotype_route` để các bước tinh chỉnh sau đó biết chính xác mọi quán mà Stage 4 đã gánh và tối ưu lại thứ tự toàn tuyến (ví dụ bằng 2-Opt).
   - **Khi chỉ là bước đi trung gian của SA (`cand_m.objective <= cur_m.objective`)**: Cho phép giữ lại tối đa **1 quán vượt ngưỡng** ở cuối (`st.len[aid] = st.len[aid].min(m.reached_len[aid].saturating_add(1))`) và giữ nguyên `st.mid_refuel[aid][0]` trong tối đa vài bước nếu `prob.agent_fuel[aid] < prob.today_refuel_line`, giúp SA có khả năng đi xuyên qua rào cản ràng buộc (constraint tunneling).

### 3.4. Bảo toàn chỉ số `mid_refuel` trong mọi Toán tử Đột biến (Hạng mục C1.4)

**Phân tích lỗi gốc:**
Mọi thao tác dịch mảng `dst.route[aid]` tại Op 0 (dòng 1802), Op 1 (dòng 1824), Op 2 (dòng 1901, 1909), Op 3 (dòng 1945, 1970), Op 4 (dòng 2002, 2023, 2030, 2051), Op 5 (dòng 2100, 2149), Op 8 (dòng 2436, 2467, 2617) và Op 9 (dòng 2324, 2394, 2439) đều chưa dịch chuyển tương ứng chỉ số `dst.mid_refuel[aid][0..2]`. Ngoài ra tại dòng 2292 của Op 9 có lỗi gõ nhầm `ab == 0` thay vì `ab == aid`.

**Thiết kế mã sửa chuẩn:**
Thay toàn bộ vòng lặp dịch mảng thủ công bằng 4 hàm nguyên tử duy trì bất biến điểm hẹn:

```rust
#[inline(always)]
pub(crate) fn route_insert_sync(st: &mut CandidateState, aid: usize, pos: usize, spot: i16) {
    let len = st.len[aid] as usize;
    debug_assert!(pos <= len && len < MAX_SPOTS);
    for i in (pos + 1..=len).rev() {
        st.route[aid][i] = st.route[aid][i - 1];
    }
    st.route[aid][pos] = spot;
    st.len[aid] += 1;
    for w in 0..2 {
        let r = st.mid_refuel[aid][w];
        if r > pos as i16 {
            st.mid_refuel[aid][w] = r + 1;
        }
    }
    normalize_refuels(st, aid);
}

#[inline(always)]
pub(crate) fn route_remove_sync(st: &mut CandidateState, aid: usize, pos: usize) -> i16 {
    let len = st.len[aid] as usize;
    debug_assert!(pos < len);
    let old = st.route[aid][pos];
    for i in pos..len - 1 {
        st.route[aid][i] = st.route[aid][i + 1];
    }
    st.len[aid] -= 1;
    for w in 0..2 {
        let r = st.mid_refuel[aid][w];
        if r > pos as i16 {
            st.mid_refuel[aid][w] = r - 1;
        }
    }
    normalize_refuels(st, aid);
    old
}

#[inline(always)]
pub(crate) fn route_reverse_sync(st: &mut CandidateState, aid: usize, a: usize, b: usize) {
    if a >= b {
        return;
    }
    // Ghi nhớ ID quán tại mốc refuel trước khi đảo đoạn a..=b
    let mut ref_spots = [-1i16; 2];
    for w in 0..2 {
        let r = st.mid_refuel[aid][w];
        if r > 0 && (r as usize - 1) >= a && (r as usize - 1) <= b {
            ref_spots[w] = st.route[aid][r as usize - 1];
        }
    }
    st.route[aid][a..=b].reverse();
    for w in 0..2 {
        if ref_spots[w] >= 0 {
            for idx in a..=b {
                if st.route[aid][idx] == ref_spots[w] {
                    st.mid_refuel[aid][w] = (idx + 1) as i16;
                    break;
                }
            }
        }
    }
    normalize_refuels(st, aid);
}
```

Và tại dòng 2292 trong Op 9 (`has_alt_branch_any`), truyền thêm `src_aid: usize` vào closure và sửa điều kiện thành `(ab == src_aid || (st.len[ab] as usize) < MAX_SPOTS - 1)`.

### 3.5. Chuẩn hóa ALNS Epoch, Stagnation theo Thời gian & Cắt nhánh nhanh trước Mô phỏng (Hạng mục C1.5)

**Thiết kế 3 cải tiến thông lượng cho `solve_day_core_ext` và `decode_and_score`:**

1. **Cập nhật trọng số ALNS theo chu kỳ 256 vòng (Ropke–Pisinger):**
   - Khai báo `op_calls = [0u32; 10]` và `op_scores = [0.0f64; 10]`.
   - Tăng `op_calls[op] += 1` **ngay trước** khi gọi `mutate_candidate`. Nếu `mutate_candidate` trả về `false` hoặc `!cand_m.valid`, điểm thưởng bằng `0.0` (nhờ vậy các toán tử vô hiệu bị hạ trọng số tự động về mức sàn `0.15`).
   - Điểm thưởng khi hợp lệ: kỷ lục đảo/toàn cục cộng `14.0`; cải thiện `cur_m.objective` cộng `6.0`; bước lùi được Metropolis chấp nhận cộng `1.2`.
   - Mỗi khi `(local_iters & 255) == 0`, cập nhật cho các toán tử được phép chạy:
     ```rust
     const RHO: f64 = 0.18;
     for k in 0..10 {
         if allowed_op[k] && op_calls[k] > 0 {
             let avg = op_scores[k] / (op_calls[k] as f64);
             weights[k] = ((1.0 - RHO) * weights[k] + RHO * avg).clamp(0.15, 12.0);
             op_calls[k] = 0;
             op_scores[k] = 0.0;
         }
     }
     ```
2. **Ngưỡng Stagnation động theo thời gian & Tối ưu `sb.elites`:**
   - Thay `if stag_iters >= 36_000` bằng kiểm tra thời gian thực mỗi 64 vòng: lưu `last_island_imp_us`, kích hoạt di cư/tái khởi động khi `stag_iters >= 1_200` **và** `now_us - last_island_imp_us >= (eff_ms * 180.0) as u64` (tương đương 18% ngân sách thời gian không có kỷ lục mới trên đảo đó).
   - Đổi kiểu phần tử `elites` thành `(u64, u64, Box<CandidateState>, DecodedMetrics)` để khi `sort_unstable_by` bên trong `Mutex`, CPU chỉ đảo con trỏ 8 byte thay vì copy cấu trúc mảng nhiều kilobyte.
   - Đệm cache line (`#[repr(align(64))]`) hoặc gộp biến đếm cục bộ trước khi cập nhật các biến nguyên tử dùng chung.
3. **Cắt nhánh Cận trên (Fast Optimistic Pre-Screen) trước `simulate_internal_fast`:**
   - Truyền `reject_floor_obj: i64` vào `decode_and_score` (tính ở vòng ngoài bằng `cur_m.objective - (14.0 * temp) as i64`, hoặc `i64::MIN / 2` khi cần đánh giá đầy đủ).
   - Ngay cuối Stage 4 (trước khi chép sang `FlatPlan` và chạy `simulate_internal_fast`), tính nhanh cận trên lạc quan `optimistic_obj`:
     - Cộng số chuỗi mới và chuỗi ngày từ `cov_chains` cộng thêm biên an toàn `+1` chuỗi nếu bất kỳ Patrol nào đi bằng mode có `spot_bonus` qua ô chưa kiểm tra (nhưng thực tế `append_patrol_moves_tracked` **đã gọi `record_spot_visit` trên từng bước di chuyển rồi**, nên `cov_chains` và tổng số Udon `prob.spot_stock.sum() - rem_stock.sum()` đã gần như chính xác tuyệt đối, chỉ có thể giảm nhẹ nếu hai xe dẫm trùng 1 quán còn đúng 1 tô Udon cùng lúc!).
     - Cộng điểm đỗ qua đêm tối đa và điểm nhiên liệu từ `p_f`, bỏ qua toàn bộ các khoản phạt (`traffic_pen = 0`, `disp_pen = 0`, `tk_patrol_pen = 0` — vì bỏ qua khoản phạt luôn tạo ra một **cận trên toán học chặt**).
   - Nếu `optimistic_obj < reject_floor_obj`, đánh dấu từ chối sớm và `return` ngay lập tức, tiết kiệm trọn vẹn chi phí đóng gói `FlatPlan` và chạy mô phỏng toàn đội xe theo từng bước thời gian.

## 4. Thiết Kế Chi Tiết Chặng 2: Memetic HGS-LNS & Hành Lang Tanker Hai Chiều

### 4.1. Pha "Education" Siêu Tốc: Layered Branch DP + Directed 2-Opt Mảng Cộng Dồn (Hạng mục C2.1)

Theo tư tưởng của [Hybrid Genetic Search](https://www.researchgate.net/publication/356580708_Hybrid_genetic_search_for_the_CVRP_Open-source_implementation_and_SWAP_neighborhood) và [AHGSLNS](https://arxiv.org/html/2402.18903v1), sau khi các toán tử lớn (Op 5, Op 7, Op 8) thay đổi tập chuỗi trên một Patrol, ta gọi hàm `educate_patrol_route(prob, dst, aid, assigned_cnt)` tốn dưới `0.5 µs`:

1. **Tiền xử lý danh sách quán theo chuỗi trong `SolverProblem`:**
   Thêm vào `SolverProblem`:
   ```rust
   pub chain_spot_offs: [u16; MAX_CHAINS + 1],
   pub chain_spots: [u16; MAX_SPOTS],
   ```
   để truy xuất tức thì mọi quán thuộc chuỗi `ch` trong bộ nhớ liên tục.
2. **Quy hoạch động chọn chi nhánh tối ưu (`Layered Branch DP`):**
   - Giả sử tuyến của Patrol `aid` đang đi qua dãy quán `s_0, s_1, ..., s_{L-1}` tương ứng với dãy chuỗi `ch_0, ch_1, ..., ch_{L-1}`.
   - Với mỗi vị trí `i` từ `0` đến `L - 1`, tập ứng viên `C_i` bao gồm chính `s_i` và các chi nhánh `s_alt` khác thuộc `ch_i` sao cho `assigned_cnt[s_alt] < prob.spot_stock[s_alt]`, `!prob.agent_daily_coll[aid].get(s_alt)` và `ch_i` chỉ xuất hiện 1 lần trên tuyến của `aid`.
   - Công thức truy hồi:
     `dp[i][b] = min_{a} (dp[i - 1][a] + cost_leg(cell(C_{i-1}[a]), cell(C_i[b])))`
     trong đó `cost_leg(u, v) = p_steps(m, u, v) * 4 + p_fuel(m, u, v)` (với `m = 1` nếu xe thiếu xăng và chưa có refuel, ngược lại `m = 0`).
   - Truy vết ngược trong `L` bước để cập nhật lại `dst.route[aid]` và `assigned_cnt`. Toàn bộ thuật toán giải **đồng thời tất cả các điểm rẽ nhánh** về nghiệm tối ưu toàn cục cho thứ tự chuỗi đó.
3. **2-Opt trên đồ thị có hướng trong `O(1)` mỗi cặp đảo:**
   - Thay thế đoạn mã bậc ba ở Op 2 (dòng 1848–1896) bằng hai mảng cộng dồn tiền tố cho tuyến dài `L`:
     - `fwd[k]`: tổng bước đi xuôi từ `route[0]` đến `route[k]`.
     - `rev[k]`: tổng bước đi ngược từ `route[k]` lùi về `route[0]` (tức `rev[k] = rev[k - 1] + p_steps(m, spot_cell[route[k]], spot_cell[route[k - 1]])`).
   - Khi thử đảo đoạn `a..=b`, tổng bước mới của đoạn đảo chính là `rev[b] - rev[a]`, tính xong trong đúng 1 phép trừ! Áp dụng tìm kiếm cải thiện đầu tiên (first-improvement) hoặc tốt nhất (best-improvement) cho đến khi không còn cặp cạnh tự cắt nào.

### 4.2. Toán tử Hình học Inter-Route 2-Opt\* & SWAP\* (Hạng mục C2.2)

- **Thay thế Op 6 (Crossover ngẫu nhiên):** Với hai Patrol `aid_a` và `aid_b`, duyệt qua tất cả các vị trí cắt `(pa, pb)` (`0 <= pa <= len_a`, `0 <= pb <= len_b`). Tính độ chênh lệch bước đi tại điểm nối:
  `delta_cross = d(prev_a, next_b) + d(prev_b, next_a) - d(prev_a, next_a) - d(prev_b, next_b)`.
  Chỉ chọn ngẫu nhiên có trọng số Softmax trong nhóm 4 cặp `(pa, pb)` có `delta_cross` nhỏ nhất (ưu tiên âm hoặc nhỏ hơn `+8` bước), sau đó nối chéo phần đuôi (bỏ qua quán trùng hoặc đã ăn trong ngày) và gọi `educate_patrol_route` cho cả hai xe.
- **Nâng cấp Op 4 thành SWAP\* (theo Vidal 2022):** Khi hoán đổi quán `sa` của `aid_a` và `sb` của `aid_b`, thay vì chỉ xét ngẫu nhiên một cặp `(sa, sb)`, lấy một xe đang có thời gian sát trần `day_steps` và duyệt các cặp `(sa, sb)` thuộc lân cận không gian của tuyến kia sao cho tổng bước hai tuyến giảm mạnh nhất mà giữ nguyên tập chuỗi bao phủ (hoặc nâng cấp chuỗi trùng thành chuỗi chưa phủ).

### 4.3. Đồng bộ hóa Tanker Hai Chiều & Quy hoạch động Đa Tanker (Hạng mục C2.3)

Dựa trên mô hình đồng bộ hóa không–thời gian của [Drexl (2012)](https://pubsonline.informs.org/doi/10.1287/trsc.1110.0400) và [VRPTW với Mobile Depots](https://pubsonline.informs.org/doi/10.1287/trsc.2020.1034), tháo gỡ nút thắt Tanker theo 3 bước:

1. **Hành lang tiếp xăng chia sẻ đường vòng (Shared-Detour Rendezvous Corridor):**
   - Trong `SolverProblem::precompute_apsp`, tiền tính sẵn một danh sách tĩnh khoảng `32..48` ô trung chuyển không phải đường nhựa (`corridor_hubs`) phân bố đều trên các trục giao thông chính của bản đồ (bằng thuật toán chọn tâm cực đại Farthest-Point Sampling trên tập ô `is_pond == 0 && is_road == 0`).
   - Trong Stages 1–2 của `decode_and_score`, khi Patrol `aid` có mốc tiếp xăng tại chỉ số `r` (`0 < r < len`), gọi `u = spot_cell[route[r - 1]]` và `v = spot_cell[route[r]]`. Thay vì bắt buộc gặp tại `u` (khiến Tanker phải đi hết quãng đường tới `u`), mở rộng tập ô hẹn `mc` sang các ô trong `corridor_hubs` thỏa mãn:
     - Patrol đủ xăng đi từ `u` tới `mc`: `p_fuel(1, u, mc) <= rem_fuel_at_u`.
     - Độ lệch hành trình của Patrol từ `u` sang `v` qua `mc` không quá `4` bước:
       `p_steps(0, u, mc) + p_steps(0, mc, v) <= p_steps(0, u, v) + 4`.
   - Chọn cặp `(ti, mc)` tối thiểu hóa hàm chi phí kết hợp `t_meet * 6 + p_steps(0, mc, v) * 4 + tanker_detour * 3`. Nhờ đó Patrol tự bước 2 ô ra ngã ba đón Tanker rồi đi thẳng sang quán kế tiếp `v` gần như không mất bước nào, trong khi Tanker tiết kiệm 6–10 bước để kịp chạy sang cứu xe tiếp theo!
2. **Ghép cặp tối ưu Tanker – Yêu cầu giữa ngày:**
   - Thay đoạn `if req_cnt == 2 && prob.num_tankers >= 2` (dòng 886–907) bằng hàm duyệt toàn bộ phép gán hợp lệ giữa `req_cnt` yêu cầu và `num_tankers` xe bồn (với số lượng xe nhỏ, nhánh cận hoặc quy hoạch động trạng thái tốn dưới `1 µs`) để cực tiểu hóa tổng thời gian hoàn thành tiếp xăng và số yêu cầu bị bỏ lỡ.
3. **Phân hoạch mặt nạ Bitmask cho Multi-Tanker EOD Sweep:**
   - Khi `prob.num_tankers >= 2` ở cuối ngày (dòng 1360), không cho Tanker 0 chạy tham lam một mình trước.
   - Chạy `dfs_eod_sweep_table` cho từng Tanker `ti` độc lập để điền bảng `best_gain[ti][mask]` và `best_seq[ti][mask]` cho mọi tập con `mask` trong `0..(1 << avail_len)` (`avail_len <= 8` nên chỉ có tối đa `256` trạng thái).
   - Kết hợp các bảng bằng quy hoạch động phân hoạch tập con:
     ```rust
     // Với 2 Tanker: duyệt mọi mask0 và tìm mask1 con của (!mask0) (hoặc SOS DP tiền xử lý max submask)
     // để cực đại hóa best_gain[0][mask0] + best_gain[1][mask1].
     ```
   - Với kỹ thuật Sum-over-Subsets (SOS) DP trên `256` phần tử (chỉ tốn `8 * 256 = 2.048` phép so sánh!), bạn tìm được cách chia việc **tối ưu toàn cục tuyệt đối** cho bất kỳ số lượng Tanker nào ở cuối ngày.

### 4.4. Kích hoạt `prefer_detour`, Truyền `t_tk_min` vào Pareto DP & Lưới 2D `relay_cells` (Hạng mục C2.4)

1. **Kích hoạt `prefer_detour`:** Tại Stage 3 (dòng 1138), gọi `run_pareto_chain_inner(..., !prob.is_last_day && (prob.fragile_roads || prob.eve_of_bottleneck))` thay vì luôn khóa cứng `false` như hiện tại.
2. **Truyền cận dưới thời gian Tanker tới điểm hẹn (`earliest_tk_arr_t`) vào `run_pareto_chain_inner`:**
   - Khi `before_refuel == true` ở Stages 1–2, tính trước `t_tk_min = (0..prob.num_tankers).map(|ti| tk_t[ti].saturating_add(prob.t_steps(tk_cell[ti], dst_last))).min().unwrap_or(0)`.
   - Sửa công thức chấm điểm mặt biên Pareto ở dòng 567 từ `-(pt.t as i64) * 1_000 + (pt.fuel as i64)` thành:
     `-((pt.t as i32).max(t_tk_min) as i64) * 1_000 - (pt.t as i64) * 5 + (pt.fuel as i64) * 40`
     để khi Patrol đến sớm hơn Tanker cũng phải đứng chờ, Patrol tự động ưu tiên chế độ lái tiết kiệm xăng (`mode 1`) giữ lại xăng dự phòng.
3. **Chọn `relay_cells` theo tâm lưới 2D `4 × 4`:**
   - Thay vòng lặp chia chỉ số 1D ở dòng 390–428 bằng 2 vòng lặp `for gy in 0..4` và `for gx in 0..4`, tính tọa độ tâm `tx = ((2 * gx + 1) * width) / 8`, `ty = ((2 * gy + 1) * height) / 8`, rồi lấy ô hợp lệ (`is_pond == 0 && is_road == 0`) có `hex_cell_dist` nhỏ nhất tới tâm `(tx, ty)` và chưa trùng lặp.

## 5. Thiết Kế Chi Tiết Chặng 3: Giá Bóng Đối Ngẫu & Fast Scenario Rollout

### 5.1. Vòng lặp Sinh Cột Có Định Hướng Giá Bóng (Primal–Dual Column Generation — Hạng mục C3.1)

Dựa trên nguyên lý định giá tích hợp của [Integer Programming Column Generation (2023)](https://opus4.kobv.de/opus4-mpc/files/246/s12532-023-00240-w.pdf) và [Matheuristics Column Generation](https://www.mdpi.com/1999-4893/14/11/313), nâng cấp luồng giao tiếp giữa Wave 1, Chokudai Beam, Wave 2 và `ExactSetPackingStitcher`:

1. **Tính vector Giá bóng khan hiếm `chain_dual_bonus: [i64; MAX_CHAINS]` sau Wave 1:**
   - Thống kê trên tập lộ trình của các đảo tốt nhất Wave 1 và trong `RoutePool`:
     - Với mỗi chuỗi còn hàng `ch`, đếm số lượng Patrol khác nhau `patrol_cov[ch]` có ít nhất một cột chất lượng cao đi qua `ch`, và tính tải thời gian trung bình `avg_load[ch]` của các cột chứa `ch`.
     - Nếu `ch` chưa xuất hiện trong nghiệm tốt nhất Wave 1: gán `chain_dual_bonus[ch] = +12_000_000` (cộng thêm `+30_000_000` nếu là chuỗi mới toàn trận).
     - Nếu `ch` chỉ xuất hiện duy nhất trên 1 Patrol (`patrol_cov[ch] == 1`) và Patrol đó đang dùng trên `92%` quỹ bước `day_steps`: gán `chain_dual_bonus[ch] = +4_500_000`. Đây chính là tín hiệu giá bóng đối ngẫu giúp Chokudai Beam và các đảo khác sinh cột gánh đỡ chuỗi `ch`, giải phóng chiếc Patrol đang quá tải đi lấy chuỗi bị bỏ sót!
2. **Đưa `chain_dual_bonus` vào `BeamConfig` và Khởi tạo Regret-2 của Wave 2:**
   - Trong `ChokudaiBeamEngine`, cộng `chain_dual_bonus[ch]` vào điểm đánh giá mở rộng nút khi thêm chuỗi `ch` trên một Patrol chưa có cột phủ `ch`.
   - Trong `init_regret2_candidate` của Wave 2, cộng `(chain_dual_bonus[ch] / 20_000)` vào độ hối tiếc `regret` (dòng 1621) để ưu tiên chèn các chuỗi nghẽn trước.
3. **Tái đồng bộ Tanker cho nghiệm ghép từ `ExactSetPackingStitcher`:**
   - Khi `ExactSetPackingStitcher::stitch_best` trả về tổ hợp cột tối ưu cho các Patrol, trích xuất dãy quán `(route, mid_refuel)` tương ứng thành một `CandidateState` và chạy qua `decode_and_score` (đã nâng cấp ở Mục 4.3) để lập lịch lại đường đi của đội Tanker đồng bộ cho toàn bộ tập cột mới ghép, rồi đẩy thêm bản kế hoạch đã tái đồng bộ Tanker này vào `raw_plans` trước khi qua `polish_and_boost_day`.

### 5.2. Định Giá Cuối Ngày Bằng Multi-Scenario Fast Rollout Cho Mọi Chế Độ Chơi (Hạng mục C3.2)

Theo phương pháp [Compound Rollout cho Dynamic Orienteering](https://ideas.repec.org/a/inm/ortrsc/v52y2018i3p691-706.html) và [Scenario-Sampling Rolling-Horizon ALNS](https://arxiv.org/pdf/2601.11010), thay vì giới hạn Lookahead chỉ cho `players == 1 && time_budget_ms >= 350.0`, thiết kế bộ **Fast Rollout 2 Kịch bản** chạy trong `2–4ms` ở Bước 6 cho mọi trận chưa phải ngày cuối khi `time_budget_ms >= 80.0`:

1. **Chọn lọc `K = 8..10` ứng viên EOD đa dạng nhất:**
   - Giữ nguyên hàm băm trạng thái cuối ngày `seen_eod` (theo `daily_chain_mask`, `end_cells`, `end_fuels >> 2`, và trạng thái đường bị tác động) trên tập ứng viên hợp lệ có số chuỗi mới không kém kỷ lục quá 1 chuỗi.
2. **Xây dựng 2 kịch bản trạng thái đường ngày `d + 1`:**
   - **Kịch bản Kỳ vọng (`S_mean`):** Cộng lưu lượng của đội nhà `tr_d.stays[c]` với lưu lượng đám đông kỳ vọng từ `repr.crowd` (nếu `players > 1`, ngược lại bằng `0`), đối chiếu ngưỡng `busy_th` và `jam_th` để suy ra `next_rs_mean`.
   - **Kịch bản Thận trọng (`S_stress`, khi `players >= 4`):** Dùng phân vị cao (hoặc kịch bản tắc nghẽn mạnh trong `repr.crowd.scenarios`) để kiểm tra rủi ro đứt gãy cầu/đường độc đạo.
3. **Đánh giá siêu tốc bằng `seed_day_fast` song song trên `thread::scope`:**
   - Với mỗi ứng viên `idx` (dùng đúng `next_stocks` đã trừ ở Mục 3.2), gọi `seed_day_fast` với hai phong cách `Blitz` và `Eco` trên `S_mean` (và `Blitz` trên `S_stress` nếu đông người chơi).
   - Vì mỗi lần gọi `seed_day_fast` chỉ mất khoảng `0.5–1.5ms`, chạy 8 ứng viên song song trên 8–16 luồng chỉ tốn **dưới 4ms thời gian thực**.
   - Hàm xếp hạng tổng hợp 2 ngày:
     `total_eval = canonical_today_score + 0.85 * rollout_expected_next_day_score`
     (trong đó mỗi chuỗi mới thu thêm được vào ngày `d + 1` được định giá sòng phẳng như chuỗi mới của trận đấu, kết hợp kiểm tra an toàn không có Patrol nào bị chết đói xăng sang ngày `d + 2`).
   - Giữ lại nhánh Lookahead sâu dùng `solve_day_core_det` khi `players == 1 && rem_la_ms >= 60.0` (đã sửa lỗi `next_stocks`) làm tầng tinh chỉnh cao nhất khi dư dả thời gian.

## 6. Kế Hoạch Kiểm Thử, Đo Kiểm (Benchmark) & Tiêu Chí Nghiệm Thu

Để đảm bảo nguyên tắc **"mọi thay đổi đều phải chứng minh bằng điểm số thực nghiệm và không gây lỗi hồi quy"**, thực hiện kiểm thử tuần tự theo danh sách sau:

### 6.1. Bộ Unit Test bắt buộc bổ sung vào `mod tests` trong `solver.rs`
1. `test_in_motion_intercept_over_128_steps_preserves_exact_fuel`: Dựng kịch bản ngày `255` bước trong đó Patrol đi chặng dài `160` bước và được Tanker đón lõng ở bước `70`; kiểm tra `metrics.valid == true` và `simulate_day_trace` khớp chính xác `end_fuels` với `DecodedMetrics`.
2. `test_lookahead_depletes_spot_stock_across_days`: Dựng bản đồ có quán chỉ còn `spot_stock = 1` ở ngày `1`; xác nhận bộ đánh giá Lookahead ngày `2` thấy tồn kho quán đó bằng `0` và điều xe đỗ sang phía quán còn hàng.
3. `test_route_sync_helpers_preserve_mid_refuel_spot`: Kiểm tra sau chuỗi thao tác `route_insert_sync`, `route_remove_sync` và `route_reverse_sync`, chỉ số `mid_refuel` luôn trỏ đúng vào quán vật lý ban đầu.
4. `test_layered_branch_dp_finds_global_shortest_chain_tour`: Dựng bản đồ có 4 chuỗi, mỗi chuỗi 3 chi nhánh xen kẽ; xác nhận `educate_patrol_route` tìm ra đúng tổ hợp 4 chi nhánh có tổng bước nhỏ nhất trùng khớp với vét cạn `3^4 = 81` tổ hợp.
5. `test_multi_tanker_bitmask_eod_sweep_beats_sequential_greedy`: Dựng thế cờ 2 Tanker và 3 Patrol cạn xăng đối xứng chéo; xác nhận quy hoạch động phân hoạch Bitmask cứu đủ cả 3 Patrol trong khi vòng lặp tham lam tuần tự cũ chỉ cứu được 2 Patrol.

### 6.2. Quy trình A/B Benchmark và Chỉ số Nghiệm thu
Chạy tập benchmark trên toàn bộ bản đồ trong `.bench/vn/practice_maps.json` và `.bench/vn/mock_contest_maps.json` ở 3 mức ngân sách thời gian (`80ms`, `250ms`, `1000ms`) và cả chế độ đơn (`players = 1`) lẫn đông đối thủ (`players = 8, 16`):

| Giai đoạn nghiệm thu | Chỉ số cần đạt so với bản gốc hiện tại | Điều kiện ràng buộc cứng |
| :--- | :--- | :--- |
| **Sau Chặng 1** | `total_iters` tăng **>= 2.0x** ở mức `250ms`; tỷ lệ ứng viên bị loại bởi `sim.valid == 0` giảm về gần `0%`; điểm trung bình không giảm ở mọi map và tăng rõ ở `Q01`, `Q18` | `simulate_day_trace(..., strict = true)` hợp lệ 100% trên mọi ngày, không vượt trần `time_budget_ms` |
| **Sau Chặng 2** | Tăng số `new_match_chains` và `daily_chains` trên các map nhiều chi nhánh GTSP và map giới hạn nhiên liệu thấp (`fuel_limit <= 75`) | Thời gian trung bình mỗi lần gọi `educate_patrol_route` dưới `1.0 µs`; kích thước stack `DecodeWorkspace` giữ dưới `512 bytes` |
| **Sau Chặng 3** | Tăng tổng điểm toàn trận (Full-Match Cumulative Score) qua tất cả các ngày nhờ vị trí đỗ qua đêm tối ưu và giảm số lần tự gây kẹt đường ở ngày nút thắt | Bước Fast Rollout cuối ngày luôn hoàn tất trong ngân sách dự phòng mà không lấn vào `time_budget_ms` |
