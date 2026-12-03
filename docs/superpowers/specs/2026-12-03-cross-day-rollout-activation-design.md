# HEXUDON Chặng A — Bật tối ưu xuyên ngày cho phòng nhiều đội

Ngày 03/12/2026. Tài liệu này đặc tả Chặng A của lộ trình thu hẹp khoảng cách với hai đội đầu giải Nhật trên `final_m1`. Phạm vi giới hạn ở `solver.rs`, hàm `select_crowd_fast_rollout` và phần cấp ngân sách thời gian gọi nó.

Mốc nền là binary đã nghiệm thu `rust_v2/bin/hexudon.exe`, SHA-256 `24372205dfa390e5881e043abf0439816f1ab1d0ee43dc0abf0be8e50ffbf5f1`, tương ứng commit `3fadd28` **không** kèm bộ thay đổi chưa commit trên working tree. Lý do loại bộ thay đổi đó khỏi mốc nền nằm ở mục 1.4.

## Đính chính 03/12/2026

Bản đầu của spec này (commit `56cd333`) có ba khẳng định sai, phát hiện khi thực thi Task 1 của plan. Các mục dưới đã sửa tại chỗ; mục này liệt kê để người đã đọc bản cũ biết cái gì đổi.

1. **Rollout không trơ.** Bản đầu nói tắt rollout không làm điểm giảm. Phép đo đó không hợp lệ: `hexudon-check timed` gỡ mọi biến `HEXUDON_*` khỏi tiến trình con (`rust_v2/src/bin/hexudon-check.rs`, bản commit dòng 282–284), nên cờ tắt rollout chưa bao giờ tới solver. Đo lại có đối chứng dương ở mục 1.3: rollout chạy cả 6 ngày và đóng góp khoảng một lượt loại.
2. **Quỹ thời gian không phải thứ đang tắt rollout.** Bản đầu suy từ mã rằng `lookahead_reserve_ms = 0` làm rollout chết ngay tại `solver.rs:11254`. Đo được rollout vẫn còn khoảng `10 ms` mỗi ngày. Mục 2.1 đã sửa, kèm một lỗi thiết kế đi theo: đòi hai chỗ dùng *cùng* vị từ sẽ tắt rollout trong cấu hình mặc định.
3. **Dao động lớn hơn đã nói.** Mười lượt mốc nền ở `2 s` cho trung vị `149`, dải `145–150`, không phải `149` tất định. Cổng đo ở mục 5 chuyển sang năm lượt mỗi nhánh.

Một khiếm khuyết bị bỏ sót được bổ sung ở mục 2.2: cổng nhận ở lớp bọc `apply_crowd_fast_rollout_stage`.

## Quan hệ với spec Giai đoạn 1 + 2

Tài liệu này **không** đặc tả lại bản vá quỹ thời gian `lookahead_reserve_ms`. Hạng mục đó đã thuộc [mục 2.4 của spec Giai đoạn 1 + 2](2026-12-02-stage1-2-foundation-and-speed-design.md), kể cả công thức dự trữ. Chặng A coi hạng mục đó là **tiền đề**, và bổ sung hai thứ spec đó chưa có:

1. Phép đo trực tiếp hành vi của rollout (mục 1.3). Spec cũ suy ra lỗi ngân sách từ đọc mã; phép đo cho thấy rollout vẫn chạy khi quỹ bằng `0`, nên suy luận đó không đứng.
2. Các khiếm khuyết trong `select_crowd_fast_rollout` và lớp bọc của nó, khiến rollout chỉ là bộ phá hoà giữa 2 ứng viên cùng số loại dù có cấp thời gian. Riêng việc cấp ngân sách theo mục 2.4 không đổi được điều đó.

Phần duy nhất trùng phạm vi với mục 2.4 là quan hệ kéo theo giữa nơi cấp ngân sách và nơi gọi, nêu ở mục 2.1.

## 1. Bằng chứng

### 1.1. Khoảng cách không phải khoảng cách tính toán

Đo `bench-jp --maps final_m1 --teams 10 --threads 16` dưới khóa `.bench/agy-research/benchmark.lock`. Artifact ở `.bench/20261203-real-budget/`.

| Ngân sách | Lượt loại theo ngày | Trung vị | Udon | Hạng thật |
| --- | --- | ---: | ---: | --- |
| `2 s/ngày`, 3 lượt | 149, 149, 149 | `149` | 167 | `#3/5` |
| `12 s/ngày`, 2 lượt | 145, 151 | `148` | 163 | `#3/5`, `#5/5` |
| `57 s/ngày`, 1 lượt | 150 | `150` | 165 | `#3/5` |

Trần là `175`. Tham chiếu chính thức: Tokyo `25/159/171`, Akashi `25/156/172`.

Luật thi đấu cho `daySeconds = 60` trên toàn bộ map JP, và `http_client.rs:1428-1431` cho thấy chế độ Live dùng gần hết cửa sổ đó. Vì vậy phép đo ở `57 s` là phép đo đúng chế độ thi đấu. Tăng tính toán `28,5` lần so với mốc `2 s` chỉ đổi `149` thành `150`.

Hai kết luận. Thứ nhất, khoảng cách `9–10` lượt loại so với Tokyo không mua lại được bằng tính toán. Thứ hai, mốc đo `2 s` mà dự án đang dùng là đại diện hợp lệ cho ngân sách thi đấu, nên không cần dựng lại hệ thống cổng đo ở `57 s`.

### 1.2. Vị trí mất điểm

Phân rã theo ngày ở `2 s`, từ `.bench/20261203-real-budget/final_m1-b2-days.stdout.log`:

| Ngày | daySteps | Lượt loại | Thiếu | Udon | Ô đông | Ô tắc |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 1 | 64 | 22 | −3 | 24 | 0 | 0 |
| 2 | 72 | 21 | −4 | 24 | 68 | 9 |
| 3 | 80 | 22 | −3 | 23 | 79 | 43 |
| 4 | 80 | 21 | −4 | 22 | 79 | 63 |
| 5 | 72 | 20 | −5 | 22 | 84 | 68 |
| 6 | 64 | 19 | −6 | 19 | 84 | 45 |
| 7 | 96 | 24 | −1 | 27 | 62 | 57 |

Ngày 5 và 6 chiếm `11` trong tổng thiếu `26`. Ngày 7 đạt `24/25`. Nếu ngày 5 và 6 chạy được như ngày 7 thì tổng là `158`, xấp xỉ `159` của Tokyo. Ngày 7 là ngày cuối, nên `is_last_day` vô hiệu toàn bộ số hạng định giá trạng thái cuối ngày.

### 1.3. Cơ chế xuyên ngày chạy, nhưng chỉ là bộ phá hoà

`hexudon-check timed` gỡ mọi biến `HEXUDON_*` khỏi tiến trình con, nên mọi cờ phải đặt **bên trong** tiến trình con. Đo bằng launcher `.bench/20261203-real-budget/launch-with-flags.ps1`, là con của `timed` và tự đặt cờ — cùng mẫu với `.bench/20261203-udon-midwait/run-room.ps1`. Đối chứng dương dùng dòng `[crowd-rollout]` mà `record_and_log_crowd_rollout_stats` (`solver.rs:11447`) in ra mỗi lần rollout được gọi khi bật `HEXUDON_PHASE_TRACE`:

| Cấu hình | Dòng `[crowd-rollout]` | Lượt loại | Trung vị | Trung vị udon |
| --- | ---: | --- | ---: | ---: |
| Mặc định, thêm `HEXUDON_PHASE_TRACE` | 6 | 149 | — | — |
| Mặc định, thêm `HEXUDON_PHASE_TRACE` và `HEXUDON_DISABLE_CROWD_ROLLOUT` | 0 | 148 | — | — |
| Mặc định | — | 149, 149, 149 | `149` | `167` |
| `HEXUDON_DISABLE_CROWD_ROLLOUT` | — | 148, 147, 149 | `148` | `161` |

Sáu dòng cho sáu ngày không phải ngày cuối, mỗi dòng `completed` tăng dần tới `6/6` và `picked=Some(_)`, mỗi lần `8–11 ms`. Tắt rollout mất khoảng một lượt loại và sáu udon. Nó có ích nhưng nhỏ, đúng như cấu trúc mã dự báo: nó chỉ chọn giữa **2** ứng viên **cùng y hệt** số loại hôm nay (mục 2.2, 2.3), nên không bao giờ đổi được hôm nay lấy ngày mai.

Đặt cạnh hai đội đầu giải, khoảng cách xếp theo đúng mức độ nhìn trước:

| Đội | Lượt loại | Cơ chế xuyên ngày |
| --- | ---: | --- |
| Tokyo | `159` | Nung đồng thời 3 ngày, tỉ lệ điểm `100:70:49` |
| Akashi | `156` | Rollout một ngày, so ứng viên bằng `A0 + 0,75·S1 + 0,05·(S0 − A0)` |
| HEXUDON | `149` | Rollout một ngày, nhưng chỉ phá hoà giữa 2 ứng viên cùng số loại |

Đáng ghi nhận là công thức so sánh của HEXUDON tại `solver.rs:11419` đã là `today_score + 0,85 · next_score`, tức đã cùng dạng và cùng cỡ trọng số với Akashi. Trọng số không phải vấn đề. Vấn đề là bốn chỗ chặn quanh nó, nêu ở mục 2.2 tới 2.5.

### 1.4. Bộ thay đổi chưa commit hồi quy trên map quyết định

Bộ thay đổi chưa commit gồm 18 file đã được đóng băng thành worktree `.bench/stage1-2/20261203-hyp-split/`, commit `2510a472`, build thành `s1-dirty.exe` SHA-256 `5e7ec0845093f8e12322365422da8a4804eb938bbf19a3fe4d79c833be9d4f4b`. Đo so cặp xen kẽ 3 lượt mỗi nhánh trên `final_m1` ở `2 s`:

| Nhánh | Lượt loại | Trung vị | Trung vị udon | Vector vai |
| --- | --- | ---: | ---: | --- |
| B0 `24372205` | 149, 149, 149 | `149` | `167` | `PTPPPTP` |
| Tree chưa commit | 150, 145, 148 | `148` | `160` | `PPPTTPP` |

Bộ thay đổi này hồi quy trên map quyết định và đổi cả lựa chọn vai. Vì nó trộn 18 file nên chưa quy được nguyên nhân cho hạng mục nào. Chặng A vì vậy đặc tả trên mốc `24372205`, và việc tách nguyên nhân của bộ thay đổi đó là công việc riêng.

## 2. Năm khiếm khuyết

### 2.1. Ngân sách thời gian, và quan hệ kéo theo giữa quỹ và điểm gọi

`solver.rs:9161-9169` chỉ cấp `lookahead_reserve_ms` khác `0` khi `use_solo_lookahead`, mà điều kiện đó đòi `prob.players == 1` tại `solver.rs:9156`. Mọi phòng nhiều đội nhận `0,0`. Mục 1.3 đo được rằng điều này **không** tắt rollout — ở `2 s/ngày` nó vẫn còn khoảng `10 ms`, đủ chấm 2 ứng viên. Quỹ thời gian vì vậy không phải thứ đang chặn; nó là điều kiện để mục 2.3 chấm được nhiều hơn 2 ứng viên.

Bản vá quỹ thời gian thuộc mục 2.4 của spec Giai đoạn 1 + 2. Chặng A thêm một ràng buộc: **có quỹ thì rollout phải chạy**. Đó là quan hệ kéo theo một chiều, không phải đẳng thức. Chiều ngược lại là sai, vì rollout đã chạy được mà không có quỹ. Bản đầu của spec đòi hai chỗ dùng *cùng* một vị từ, và vì vị từ đó chứa cờ opt-in, nó tắt rollout trong cấu hình mặc định — đúng phần đóng góp mà mục 1.3 vừa đo.

Tách thành hai vị từ, cái sau chứa trong cái trước:

```rust
// Unchanged legacy condition: whether the crowd rollout runs at all.
fn crowd_rollout_runs(use_solo_lookahead: bool, is_last_day: bool, players: i32, disabled: bool) -> bool {
    !disabled && !use_solo_lookahead && !is_last_day && players > 1
}

// Whether it also gets reserved time. Strictly narrower, so reserve > 0 implies it runs.
fn crowd_rollout_eligible(use_solo_lookahead: bool, is_last_day: bool, players: i32,
                          time_budget_ms: f64, disabled: bool, budget_opt_in: bool) -> bool {
    budget_opt_in
        && time_budget_ms >= 300.0
        && crowd_rollout_runs(use_solo_lookahead, is_last_day, players, disabled)
}
```

Điểm gọi `solver.rs:9880-9883` dùng `crowd_rollout_runs`, giữ đúng hành vi cũ. Biểu thức quỹ dùng `crowd_rollout_eligible`. Nếu quỹ được cấp mà rollout không chạy, phần thời gian đó bị giữ lại rồi không ai dùng và `rem_pre_polish` ở `solver.rs:9204` mất trắng; quan hệ chứa trong bảo đảm điều đó không xảy ra. Lưu ý `solver.rs:9203` đã kẹp tổng dự trữ bằng `available * 0.54`, nên nhánh mới không thể làm cạn phần tìm kiếm chính.

### 2.2. Lọc cứng theo số loại hôm nay

`solver.rs:11299-11304` chỉ nhận ứng viên có `(new_match_chains, daily_chains)` bằng đúng ứng viên tốt nhất hôm nay:

```rust
let k = (
    tr.daily_chain_mask.popcount_andnot(&prob.match_chain_mask),
    tr.daily_chains,
);
(k == best_chain_key).then_some((idx, *sc))
```

Hệ quả: rollout chỉ là bộ phá hòa trong nhóm cùng số loại. Nó không thể chọn kế hoạch kém hôm nay để hơn ngày mai, tức không thể thực hiện đúng giao dịch mà ca ngày 3 sang ngày 4 trên `final_m1` cần.

Có một cổng thứ hai cùng ý nghĩa, ở lớp bọc. `apply_crowd_fast_rollout_stage` tại `solver.rs:11195-11197` chỉ nhận ứng viên rollout đã chọn khi `(cand_new, tr_p.daily_chains) >= (best_new, best_trace.daily_chains)`. Nới riêng bộ lọc trong `select_crowd_fast_rollout` mà không sửa cổng này thì ứng viên kém một lượt loại được chọn rồi bị vứt — thay đổi thành no-op âm thầm. Cổng ở lớp bọc phải nhận đúng những gì bộ chọn cho vào, và giữ nguyên hành vi cũ khi chưa nới.

Nới theo hai trục khác nhau, vì hai tiêu chí có tính chất khác nhau:

- Giữ **chặt** `new_match_chains` bằng nhau. Loại chưa thu được cả trận là tiêu chí 1, đáng `600_000_000`, và mất là mất vĩnh viễn. Không đánh cược trục này.
- Cho `daily_chains` kém nhiều nhất `1`. Tiêu chí 2 tính theo từng ngày nên một lượt loại hụt hôm nay có thể bù ngày khác.

Kèm một tính chất an toàn **phải kiểm bằng test, không được suy luận rồi tin**: vì `combined = today_score + 0,85 · next_score`, và cả hai thang (`canonical_plan_score`, `score_config_plan`, cùng qua `score_canonical_inner`) tính một lượt loại bằng `100_000_000` (`polish.rs:313-314`), một lượt hụt hôm nay tốn `100_000_000` còn một lượt thêm ngày mai chỉ trả `85_000_000`. Bản đầu của spec ghi `16_000_000` — đó là trọng số của hàm mục tiêu SA ở `solver.rs:5600`, không phải hàm rollout dùng. Tỉ lệ không đổi nên tính chất bên dưới vẫn đứng, nhưng thang thật có hệ quả: biên điểm `35_000_000` ở bộ chọn và lớp bọc nhỏ hơn một lượt loại, nên phải nới thêm đúng một lượt loại khi cờ bật, nếu không phép nới bị chặn ngay ở biên. Khi đó phép nới không lật kế hoạch lúc ngày mai chỉ hơn một lượt, và chỉ lật khi hơn từ hai lượt. Tính chất này phụ thuộc việc `today_score` và `score_config_plan` thực sự cùng thang, nên nó là nội dung của test số 4 ở mục 4 chứ không phải giả định của thiết kế.

### 2.3. Trần hai ứng viên

`solver.rs:11311` cấp phát `Vec::with_capacity(2)`, `solver.rs:11324-11327` thoát vòng khi đủ `2`, `solver.rs:11330-11332` trả `None` nếu chưa đủ `2`. Akashi xét tới `8` phương án, Tokyo nung cả ba ngày.

Trần suy ra từ ngân sách thay vì hằng số. Mỗi ứng viên tốn một `seed_day_fast`, một `GridInfo::new` trên `1024` ô, một `simulate_day_trace` và một `score_config_plan`. Đo chi phí thực tế một lượt trước, rồi đặt

```
k_max = (lookahead_reserve_ms / chi_phi_mot_ung_vien_ms).floor().clamp(2, 8)
```

Giữ nguyên phần khử trùng trạng thái cuối ngày theo `(end_cells, end_fuels >> 2)` ở `solver.rs:11313-11328`. Đó là cơ chế tốt và là thứ bảo đảm `k_max` ứng viên thực sự khác nhau về thế cờ.

Không hoist `GridInfo::new` ra ngoài vòng: `next_traffic` ở `solver.rs:11364-11369` phụ thuộc `tr.stays` nên khác nhau theo từng ứng viên.

### 2.4. Thoát sớm phá hủy kết quả đã có

Ba chỗ trả `None` giữa vòng và bỏ luôn công việc đã làm xong:

- `solver.rs:11360-11362` — hết hạn giữa vòng.
- `solver.rs:11383-11385` — hết hạn sau `seed_day_fast`.
- `solver.rs:11408-11410` — `!next_tr.valid` **hoặc** hết hạn.

Chỗ thứ ba là khiếm khuyết nặng nhất. Một ứng viên có bản xem trước ngày mai không hợp lệ sẽ xóa **toàn bộ** kết quả rollout, kể cả các ứng viên trước đó đã chấm xong hợp lệ. Trên map nhiều đội, bản xem trước không hợp lệ là chuyện thường, vì `seed_day_fast` chạy trên giao thông dự báo chứ không phải giao thông thật.

Sửa:

- `!next_tr.valid`: `continue`, bỏ riêng ứng viên đó.
- Hết hạn ở cả ba chỗ: `break`, rồi trả `best_pick` đang giữ.

Hàm chỉ trả `None` khi thực sự không chấm xong ứng viên nào.

### 2.5. Một kịch bản xem trước duy nhất

`solver.rs:11381` chỉ dùng `TacticalStyle::Blitz`, và `solver.rs:11364` chỉ dựng một dự báo giao thông.

Akashi dùng hai dự báo và lấy đánh giá ngày mai **thấp hơn** trong hai, tức thế thủ trước bất định ngoại sinh. Đây là lựa chọn đúng về rủi ro: giao thông ngày mai là thứ ta không chọn được, nên phải lấy kịch bản xấu.

Thêm một dự báo thận trọng trong đó ô đang đông hoặc tắc không được giả định tự thông, rồi lấy `min` của hai `next_score`. Xếp ưu tiên thấp hơn bốn mục trên, bật riêng và đo riêng, chỉ chạy khi còn thời gian sau khi đã chấm `k_max` ứng viên ở kịch bản cơ sở.

Ghi chú về thứ tự lấy cực trị, để không lặp lại sai sót dễ gặp: lấy `min` trên **giao thông** là đúng vì đó là bất định ngoại sinh, nhưng lấy `max` trên **phong cách chiến thuật** cũng đúng vì đó là thứ ta tự chọn. Không trộn hai trục vào cùng một phép cực trị.

## 3. Những điều không làm trong Chặng A

- **Không** dựng bảng độ với tới theo xăng. Đó là Chặng B. Bảng đó là tín hiệu trạng thái cuối ngày tốt hơn, nhưng tín hiệu tốt hơn cho một cơ chế đang trơ vẫn ra số không. Phải bật cơ chế trước.
- **Không** nung nhiều ngày đồng thời. Đó là Chặng C, và nó đòi đổi biểu diễn `CandidateState` sang nhiều ngày trong khi `decode_and_score` đã chiếm khoảng `51%` CPU.
- **Không** đổi trọng số xăng cuối ngày. Trên `final_m1`, `fragile_roads` bằng `true` theo `solver.rs:328` vì `busyThreshold = 1`, và `horizon_min_steps = 64 ≤ 76`, nên `solver.rs:5457` chọn `udon_w = 18_000`. Quy về thang udon, đoạn `[starve_fuel_line, danger_fuel_line)` đang ở `15_500 / 18_000 = 0,86`, đã ngang thang mà đội vô địch khuyên là phải đạt. Ngoài ra `6` xăng ở thang udon chỉ đáng `108_000` điểm so với `16_000_000` của một lượt loại, nên không trọng số xăng tuyến tính nào, ở bất kỳ thang nào, định giá nổi vách đó.
- **Không** làm hạng mục tăng tốc Giai đoạn 2. Mục 1.1 cho thấy `28,5` lần tính toán đổi được `0–1` lượt loại, nên mục tiêu `1,8x` đổi được lượng không đo nổi. Hoãn tới khi đường cong ngân sách dương trở lại.
- **Không** lấy bộ thay đổi 18 file chưa commit làm mốc nền, theo mục 1.4.

## 4. Kiểm thử

Thêm vào `mod tests` của `solver.rs`:

1. `crowd_rollout_reserve_implies_rollout_runs` — trên bảng cấu hình gồm ngày cuối, `players == 1`, ngân sách dưới ngưỡng, cờ tắt rollout và cờ opt-in tắt: quỹ dương thì rollout chạy; và khi cờ opt-in tắt, rollout vẫn chạy đúng như hành vi cũ. Vế thứ hai là test hồi quy cho lỗi thiết kế ở bản đầu.
2. `test_crowd_rollout_keeps_best_when_a_later_preview_is_invalid` — dựng tập ứng viên trong đó ứng viên thứ hai có bản xem trước ngày mai không hợp lệ; khẳng định hàm trả về ứng viên thứ nhất chứ không phải `None`. Đây là ca hồi quy cho mục 2.4 và phải **trượt** trên mốc nền.
3. `test_crowd_rollout_never_trades_a_match_new_chain` — ứng viên có `new_match_chains` nhỏ hơn bản tốt nhất không bao giờ được chọn, dù điểm ngày mai cao bao nhiêu.
4. `test_crowd_rollout_needs_two_next_day_chains_to_give_up_one_today` — kiểm tính chất ở mục 2.2, gồm cả giả định `today_score` cùng thang với `score_config_plan`.
5. `test_crowd_rollout_candidate_count_honors_budget` — trần ứng viên suy ra từ ngân sách, nằm trong `[2, 8]`, và hàm không vượt `lookahead_reserve_ms`.
6. `rollout_wrapper_accepts_what_the_selector_admits` — cổng nhận ở lớp bọc nhận đúng những gì bộ chọn cho vào khi đã nới, và giữ nguyên hành vi cũ khi chưa nới.

Chạy `cargo test` bằng toolchain trong plan `2026-12-02` và giữ các bất biến đã chốt ở đó: `HK_MAX_K = 13`, `SA_HK_MAX_K = 10`, `VND_HK_MAX_K = 11`, `size_of::<EvalCacheSlot>() == 64`, và không làm phình `SolverProblem`.

## 5. Cổng đo

Chạy dưới khóa `.bench/agy-research/benchmark.lock` qua `hexudon-check timed`, mỗi lượt một artifact riêng.

Cấu hình: `bench-jp --maps <map> --teams 10 --threads 16 --budget 2.0`, năm lượt mỗi nhánh, xen kẽ B0 và ứng viên. Mốc B0 là bản build lại từ `3fadd28` bằng cùng toolchain với ứng viên, không phải bản đã nghiệm thu `24372205`: hash khác nhau vì build không tái lập từng byte, trung vị hai bản trùng nhau ở `149`, và so ứng viên với một bản build cùng cách là so cùng loại với cùng loại. Map mục tiêu `final_m1`, map holdout `semi_m2`. Thêm một lượt `--budget 57.0` trên `final_m1` để xác nhận không có đảo chiều theo ngân sách.

Giữ kỷ luật chấm điểm của cổng đối thủ: so bằng **tổng hạng** chứ không phải trung bình đã làm tròn, yêu cầu mọi lượt có `inv = 0`, và thắng phải nghiêm ngặt.

| Tiêu chí | Ngưỡng |
| --- | --- |
| `final_m1` trung vị lượt loại | `>= 152` để qua. `150–151` chưa đủ, phải điều tra. `<= 149` là trượt. |
| `final_m1` trung vị udon | Không thấp hơn trung vị B0 `167` quá `3` |
| `semi_m2` trung vị lượt loại | Không thấp hơn trung vị B0 |
| Ngày lỗi | `0` trên mọi lượt, mọi map |
| Đảo chiều ngân sách | Lượt `57 s` không thấp hơn lượt `2 s` quá `2` |

Mốc `152` chọn theo dao động đã đo: mười lượt B0 ở `2 s`, gộp bản đã nghiệm thu và bản build lại, cho trung vị `149` và dải `145–150`. Vì có lượt rơi thấp như `145`, cổng dùng trung vị năm lượt chứ không phải ba. Đích cuối của Chặng A là `156` của Akashi.

Mỗi khiếm khuyết trong năm mục ở phần 2 bật tắt bằng biến môi trường riêng theo thông lệ kho, để có đối chứng riêng và quy được nguyên nhân. Mọi lượt bật cờ phải đi qua launcher đặt cờ bên trong tiến trình con, vì `hexudon-check timed` gỡ biến `HEXUDON_*`. Mỗi ma trận đo mở đầu bằng một lượt đối chứng dương với `HEXUDON_PHASE_TRACE`, kỳ vọng `6` dòng `[crowd-rollout]` trên `final_m1`; `0` dòng nghĩa là cờ không tới solver và mọi số sau đó vô nghĩa.

## 6. Lộ trình sau Chặng A

| Chặng | Nội dung | Cơ sở |
| --- | --- | --- |
| B | Bảng ngưỡng xăng mở loại, tra theo ô kết thúc, hợp theo đội, phạt có trần | Khe hở cả hai đội Nhật bỏ lại. Ứng viên `c011-terminal-reachability` của Akashi bỏ hẳn trục xăng và chưa bao giờ được áp dụng. Bản thử trong thế hệ 8 cộng phần xăng thiếu vào thời gian di chuyển, tức trộn đơn vị, và bị tắt vì hồi quy. |
| C | Nung nhiều ngày đồng thời, chiết khấu hình học | Cơ chế tạo ra `159` của Tokyo |
| — | Tách nguyên nhân hồi quy của bộ 18 file chưa commit | Mục 1.4 |
