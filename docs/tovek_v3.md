# Tovek V3

Nhánh `tovek-v3`, tách sau V2.7. Mục tiêu: rẻ hơn V2.7 nhiều lần và chất lượng output hơn ở mọi mặt.
Số đo: Xeon E5-2680 v4 ×2 (56 luồng), máy có ~50% tải nền nên chỉ tin phép đo xen kẽ.

## Kiến trúc

Vẫn là dây chuyền bytecode → CFG → SSA → cấu trúc → các pass AST. Cái đổi là **pass chỉ chạy khi có việc**.
Đo trước khi sửa: 78% thời gian các pass AST nằm ở những hàm pass đó không đổi gì; chỉ ~2% cặp (pass, hàm) đổi
output.

- `ast/src/functions.rs`: danh sách hàm của chunk, tìm một lần (`Chunk::of`). `marked` đánh dấu hàm thoả một điều
  kiện cần rẻ; pass chỉ dựng census, map, dominator cho các hàm đó. Pass tạo hàm mới phải gọi `functions::refresh`;
  pass đếm số chủ của một hàm phải chạy trong `functions::unowned`.
- `luau-lifter/src/temporaries.rs`: giá trị chỉ dùng một lần đi thẳng vào nơi đọc lúc lift. Điều kiện phải khớp
  vòng quét đầu của `cfg/src/ssa/inline.rs`; sửa một bên phải sửa bên kia.
- `cfg/src/ssa/construct/versions.rs`: SSA đánh số phiên bản liên tiếp (`RegisterGroups`, `ast::dense`) thay cho
  các map băm.
- Các visitor (`visit_rvalues`, `visit_local_reads`…) là generic thay cho `dyn FnMut`.

Riêng phần tăng tốc giữ output **giống hệt từng byte** trên 23.196 script (6 corpus).

## Lõi mới (`luau-lifter/src/engine`)

Mỗi hàm đi qua một đường duy nhất: **phân tích → kế hoạch → kiểm tra độc lập → in**. Kế hoạch không khớp bytecode thì
hàm đó lùi về đường CFG cũ, không in code đoán. Bảng `--stats-json` ghi lý do và pc của từng lần lùi.

| Bước | Nơi | Việc |
|---|---|---|
| Phân tích | `analysis/` | Chia bytecode thành thao tác, khối, SSA. Khối không tới được giữ chỗ nhưng không có cạnh |
| Kế hoạch | `plan/flow.rs` | Gộp khối thành cây `and`/`or`/`if`-expression, nhánh, vòng lặp |
| | `plan/webs.rs` | Các phiên bản của một thanh ghi gặp nhau ở chỗ nhập nhánh là **một biến**; chọn chỗ khai báo |
| | `plan/constructors.rs` | Bảng và các phép gán field của nó thành một hằng bảng |
| | `plan/order.rs` | Thứ tự tính toán sai thì cho toán hạng một `local`, không từ chối hàm |
| Kiểm tra | `verify/control.rs`, `verify/decisions.rs` | Dựng lại mọi cạnh từ cấu trúc và từ cây điều kiện |
| | `verify/variables.rs` | Theo từng cạnh: biến có đang giữ đúng giá trị mà VM đọc không |
| | `verify/cells.rs` | Vòng đời biến mà closure chia sẻ |
| | `verify.rs` | Mỗi thao tác chạy đúng một lần, đúng thứ tự |
| In | `present/` | Dựng AST. Không quyết định gì về nghĩa |

Muốn sửa cách viết thì sửa `plan/` hoặc `present/`. `verify/` không dùng kết quả trung gian của `plan/`, nên luật mới
viết sai sẽ bị từ chối (hàm lùi về đường cũ) thay vì in ra code sai.

### Trả lại lời gọi ngay ở bytecode (`engine/recover/copies`)

Luau `-O2` chép mã của hàm cục bộ vào chỗ gọi; line info cho biết mã nào là của hàm nào. Trước khi phân tích, mỗi đoạn
như vậy được so **từng thao tác** với hàm của nó. Khớp hết thì cả đoạn thành lại `nạp hàm; đối số; CALL`, nên mọi bước sau
đọc đúng bytecode mà trình biên dịch sinh ra khi không inline. Không khớp thì để nguyên, bộ de-inline trên AST lo phần còn lại
(và toàn bộ file `-g0`).

| Nơi | Việc |
|---|---|
| `copies.rs` | Tìm chỗ bắt đầu, thử các hàm có thể, mỗi vòng một lớp inline (`ROUNDS`). Chọn hàm giải thích được nhiều mã nhất |
| `copies/compare.rs` | Chạy hàm và đoạn mã song song: mỗi thanh ghi của hàm đang nằm ở những thanh ghi nào. Đối số là hằng thì tính ngược (`solve`), rẽ nhánh bị bỏ thì thử từng khả năng (`Guess`) |
| `copies/words.rs` | Một lệnh làm gì, không phụ thuộc dạng hằng hay dạng thanh ghi |
| `copies/frame.rs` | Khung gọi: dời mã tính đối số vào đúng ô, kết quả rơi đúng chỗ, `false` hay bỏ trống (`Flags`) |
| `copies/rewrite.rs` | Ghép mã, đổi địa chỉ nhảy, dòng, biến debug |

Mọi lời gọi trả lại, dù chắc đến đâu, đều giữ chú thích `-- inferred equivalent call`: nó báo cho người viết script rằng
chỗ đó trong bytecode đã bị inline, nên `hookfunction` vào hàm sẽ không bắt được. Xem vì sao một bản sao không thành lời gọi: `MEDAL_TRACE_RESTORE=1` (lý do và cặp pc dừng), `MEDAL_TRACE_GUESSES=1` (từng lần thử đối số).
Giải mã hỏng sau bước này thì chạy lại với mã để nguyên.

Helper được in hai bản: một bản để **so khớp** với các bản sao Luau đã inline (dòng của bản sao là dòng của helper), và một
bản để **hiển thị**. Khi đổi dạng in của mã nằm trên dòng của helper, phải đổi cho cả helper và bản sao.

## Luật chất lượng mới

| Mặt | Luật | Nơi |
|---|---|---|
| Cấu trúc | `{}` rồi gán key định danh: giữ dạng gán / `function M.f()`, vì Luau biên dịch hằng bảng thành DUPTABLE. Chỉ khi Luau đoán lại đúng kích thước bảng, nếu không thứ tự `pairs` đổi | `ast::stores_record`, `keeps_stores` |
| Cấu trúc | Không có LOADNIL trước nhánh là `if`-expression; có LOADNIL (kể cả đã thành mã chết) là câu lệnh | `BindingRoles::declared_nil`, `compact_conditionals` |
| Cấu trúc | Method theo lớp: component `:extend`, metatable có field chung | `recover_methods::Class` |
| Định dạng | `local x = nil` in thành `local x`; `if`-expression dài xuống dòng theo `then`/`else` | `formatter` |
| Tên | assert/error, `ClassName`, `load("Maid")`, `X.new()`, getter, `require("a/b")`, module trả về, `:extend("Tên")` | `name_locals` |
| De-inline | Tham số hằng bị closure giữ (`initStat(player, "Level")`) | `deinline/kept_constants.rs` |

### Dựa vào số dòng (`-g1`)

Bytecode `-g1` ghi dòng của từng lệnh. V3 mang dòng đó qua mọi pass (`node_origins`, `Origin::parts`) và dùng nó làm bằng
chứng. Không có dòng (`-g0`) thì các luật này tắt.

| Mặt | Luật | Nơi |
|---|---|---|
| Định dạng | Dòng trống, bảng một dòng hay nhiều dòng, đối số và chuỗi method xuống dòng, `if`/hàm một dòng: theo mã gốc | `source_lines`, `formatter/layout.rs`, `luau-lifter/src/source_layout.rs` |
| Biến | Giá trị tính ở dòng **trên** dòng của lệnh đọc nó là một `local`, không gộp vào biểu thức | `BindingRoles::declared`, `evaluated_above` (`cfg/src/ssa/inline.rs` và `temporaries.rs`, hai bên phải khớp) |
| Cấu trúc | Hai lệnh RETURN là hai `return`; RETURN do nhảy tắt có dòng của lệnh trước nó, nên không phải `return` được viết | `ReturnSite`, `ends_in_written_return`, `flatten_guards::falls_off` |
| Cấu trúc | `elseif` hay `end` + `if`: theo dòng `end` phải đứng | `source_lines::{continues, ended_before}` |
| Cấu trúc | Guard `continue` chỉ có khi còn đủ hai dòng cho `continue` và `end` (trước đây bịa 317, mã gốc có 96, nay 122) | `recover_guard_continue::written_guards` |
| Cấu trúc | Nhánh đứng trước trong mã gốc là nhánh `then` (`if not x … else …`) | `source_lines::else_stands_first` |
| Cấu trúc | Giá trị mặc định ghi vào biến (`if x == nil then x = K end`) là câu lệnh, không gộp thành biểu thức | `mark_conditional_stores` (`cfg/src/source_bindings.rs`), `defaults` (`construct/versions.rs`) |
| Cấu trúc | Hai `return` trên cùng một dòng là `return if … then … else …` | `compact_conditionals::returned_select` |
| Cấu trúc | `return x` cuối một nhánh rồi `return x` sau `if`: vẫn là hai `return` khi RETURN trong nhánh nằm dưới dòng của lệnh trước nó | `source_lines::ends_in_written_returns`, `factor_common_tails` |
| Cấu trúc | `local v = if …` đọc một lần ngay ở lệnh sau, trên dòng của lệnh đó: đặt vào chỗ đọc | `compact_conditionals::taken_where_read` |
| Biến | `ok, state.value = f()`: kết quả ghi vào trường trên dòng của lời gọi là một phép gán | `fold_tuple_copies::stored` |
| De-inline | Bản chép phải mở đầu bằng code trên dòng của helper; helper mà line info không thấy bản chép thì không thử | `deinline::LineFilter`, `deinline/evidence.rs` |
| Cấu trúc | Vòng `for` Luau trải phẳng (`-O2`) cuộn lại: các nhóm câu lệnh liên tiếp lặp lại đúng một dãy dòng, khác nhau chỉ ở số đếm theo cấp số cộng. Nhóm nằm trên một dòng còn cần dòng trống (dòng `for`/`end`) quanh nó, vì `x(); x()` cũng viết được trên một dòng | `reroll_loops` |

### Dựa vào cách Luau cấp thanh ghi

Luau giữ thanh ghi của một biến suốt phạm vi của nó, nhưng **cấp lại thanh ghi của biến đã chết** cho biến mới (`local y`
có thể lấy thanh ghi của `x` đã hết dùng). Nên chỉ những luật sau là chắc:

| Mặt | Luật | Nơi |
|---|---|---|
| Biến | Ghi vào thanh ghi R trước một lần đọc giá trị cũ của R ở phía dưới: là gán lại biến đó | `versions.rs::assigned_again` |
| Biến | Giá trị đọc chính biến trong thanh ghi của nó (`x = x .. y`, `x = math.clamp(x, 0, 1)` qua thanh ghi tạm cùng dòng): gán lại | như trên |
| Biến | Hằng nạp ở dòng trên lệnh cập nhật đọc nó, hay bản sao cho cập nhật cùng dòng (`text ..= x`): gán lại | như trên |
| Biến | `a, b, x = f()` với một kết quả đi qua thanh ghi tạm: một phép gán | `fold_tuple_copies::stored` |
| Cấu trúc | `return x` mà Luau đã gộp vào chỗ nhảy (cùng thanh ghi, dòng của lệnh trước, biến khai báo `local x` không giá trị): trả lại thành nhảy | `luau-lifter/src/unfold_returns.rs` |
| Cấu trúc | `while true` mà RETURN cuối hàm là lối ra duy nhất: `break` rồi `return` sau vòng lặp | `cleanup_returns::return_after_loops` |
| Định dạng | Hằng của nhiều biến đứng theo thứ tự thanh ghi, trên các câu lệnh vào thanh ghi cao hơn; chuỗi nối hằng và bảng hằng (`local out, i = "" .. "x", 1`, `{ 1, 2 }`) cũng vậy | `destruct.rs::loaded_at`, `sequentialize` |

### Toán hạng `and`/`or`

`a == b and f()` nạp `false` trên dòng của phép so sánh; `local x = false` thì nạp ở dòng trên. Dòng quyết định biểu thức
hay câu lệnh (`BindingRoles::operand`, `select_operand`); trong hàm Luau inline thì gộp sau khi đã dựng lại lời gọi
(`fold_boolean_operands`). Một giá trị như vậy rồi bị `if` kiểm là biến, trừ khi là đối số của hàm inline. Lời gọi một kết quả
trong `return` (`return (f())` không có trong mã gốc) là nhánh của `return if … elseif …`.

### Mã do roblox-ts sinh ra

| Mặt | Luật | Nơi |
|---|---|---|
| Tên | `_G[script]` là `TS`; `TS.import(script, …, "layout")` chỉ để lấy từng trường là `_layout`, còn lại là `Layout` | `name_locals::import_name` |
| Tên | Biến giữ trường viết hoa của một module giữ nguyên tên trường (`Fusion.New` → `New`; mã gốc làm vậy 1.718/1.748 lần) | như trên |
| Tên | Lớp theo `__tostring`, đối tượng dựng trong `new` là `self` | `name_locals::metatable_name` |

### Khác

- `ast/src/learned_names.tsv` (1.384 luật, ~32 KB): ngữ cảnh của biến → tên, học từ ~20.700 script mã nguồn mở; chỉ giữ tên
  thấy ở từ 30 repo trở lên. Là bảng tra cứu, không có mô hình. Sinh lại bằng script ngoài repo, chưa đưa vào `scripts/`.
- De-inline: danh sách hằng của bản chép, nhánh bị hằng cắt, chuỗi nội suy bị gộp, đối số là hàm, phần tử của danh sách.
- Danh sách không khép lại được sau khi dựng lời gọi: thử lại với lời gọi để ngoài danh sách, rồi không dựng lời gọi nào
  (`ast::set_list::Calls`), trước khi từ chối.
- Hằng mà closure của bản chép giữ lại được khai báo ngay chỗ tạo closure (`literal_sharing` nhận `kept`).
- Builtin trả đúng một kết quả không cần ngoặc `(f(x))` ở `-O2` (`untruncate_arguments`; trước đây thừa ~2.000 cặp ngoặc trên tập sạch).
- Hàm Luau inline ở nơi khác được lift hai lần: một bản giữ dạng của bản chép (tắt mọi luật dòng và thanh ghi) để dựng lại lời gọi,
  một bản như chưa bị inline, thay vào sau khi dựng xong (trừ hàm chứa bản chép của hàm khác: lời gọi dựng trong nó sẽ mất).
- Chuỗi trong một chuỗi nối dài giữ riêng (`name .. " is a " .. "long text"`), vì Luau không gộp chúng; de-inline so một chuỗi nối
  toàn hằng như một chuỗi.
- De-inline: cờ cuối bỏ trống (`checkArgs(name, kind, v)`: Luau gộp `(v == nil and optional) or …` thành `type(v) == kind`);
  helper trả nhiều giá trị mà nơi gọi chỉ lấy một; module có vòng quét frame `repeat s += 1 until debug.info(s, "s") ~= …`
  với `error(msg, s)` nằm trong `if` vẫn dựng lại lời gọi.

## Kết quả so với V2.7

CLI release, `decompile-folder`, đo xen kẽ, thời gian nhỏ nhất. A: 1.029 script lạ (19 repo). B: 3.400 script đã dùng để viết
luật, bỏ `Region.lua` (V2.7 tốn 18,9 GB RAM cho file này).

| | A | B |
|---|---:|---:|
| 1 luồng | ×1,86 | ×1,86 |
| 8 luồng | ×2,16 | ×2,31 |
| 28 luồng | ×1,49 | ×2,30 |
| 56 luồng | ×1,13 | ×1,94 |

Script nặng: 82 script chậm nhất của mọi tập, từ lúc V3 vừa xong tới sau khi bỏ các bước lặp lại (mỗi giá trị đổi, duyệt cả hàm;
output giống hệt từng byte trên ~63.000 script):

| | Trước | Sau | |
|---|---:|---:|---:|
| 1 luồng | 27,7 s | 18,5 s | ×1,50 |
| 8 luồng | 5,2 s | 2,5 s | ×2,07 |
| 28 luồng | 3,6 s | 1,5 s | ×2,44 |
| 56 luồng | 3,8 s | 1,5 s | ×2,49 |

V2.7 chưa xong bộ này sau 280 s. Script chậm nhất của tập huấn luyện 4,2 → 1,1 s. Với A và B (script thường) tốc độ không đổi đáng kể.

A với nhiều luồng bị một file giữ lại: `ecr` mất 0,20 s (V2.7: 0,12 s) vì nay dựng lại được các lời gọi của nó (output 80 KB
còn 64 KB). Binary 11,04 → 11,92 MB. RAM: 1 luồng 26,8 → 28,7 MB, 28 luồng 107,6 → 108,2 MB (A); file lớn nhất 71,3 → 64,0 MB.

Chất lượng: biên dịch lại output rồi so với bytecode gốc; tên so với `-g2`. Sạch: 1.046 script của ~70 repo **không bao giờ dùng
để viết luật hay học tên**.

| | A: V2.7 | A: V3 | B: V2.7 | B: V3 | Sạch: V2.7 | Sạch: V3 |
|---|---:|---:|---:|---:|---:|---:|
| Script bị từ chối | 3 | 0 | 14 | 0 | 6 | 0 |
| File tương đương hoàn toàn | 66,8% | 86,5% | 73,0% | 88,9% | 46,6% | 69,9% |
| Hàm khớp hoặc tương đương | 92,5% | 97,2% | 95,1% | 98,0% | 88,8% | 95,0% |
| Hàm khớp từng lệnh | 79,6% | 90,3% | | 90,3% | 72,1% | 83,0% |
| Lệnh khớp hoặc tương đương | 80,0% | 92,3% | 87,6% | 93,5% | 69,5% | 83,3% |
| Lời gọi inline dựng lại | 69,9% | 92,1% | 81,0% | 88,1% | 76,9% | 85,5% |
| Tên biến đúng (không biết tên file) | 32,5% | 37,2% | 23,3% | 34,4% | 24,9% | 28,6% |
| Tên sinh chung chung (`v`, `p`, `k`) | 34,4% | 28,5% | 42,5% | 30,9% | 40,5% | 36,0% |
| Giống mã gốc (token) | 0,916 | 0,946 | | 0,891 | 0,840 | 0,866 |
| Dòng trống đúng chỗ (giữ / đúng) | 89,3 / 79,9% | 95,9 / 97,1% | | | | |

Mã roblox-ts (363 script của tập huấn luyện, nên **không phải** tập sạch):

| | V2.7 | V3 |
|---|---:|---:|
| File tương đương hoàn toàn | 17,9% | 79,6% |
| Hàm khớp hoặc tương đương | 85,2% | 97,1% |
| Lệnh khớp hoặc tương đương | 48,2% | 91,6% |
| Lời gọi inline dựng lại | 79,1% | 87,3% |
| Tên biến đúng | 18,7% | 33,1% |
| Tên sinh chung chung | 53,9% | 35,7% |

Từ chối: 0 trên toàn bộ ~73.000 lượt (A, B, 5 biến thể `-O/-g`, 20.736 script huấn luyện và 3.138 script sạch, cả `-g1` lẫn `-g2`).

Kiểm chứng hành vi (chạy bản gốc và bản decompile rồi so kết quả in ra): 531 fixture × `-O0/1/2` × `-g0/1` chỉ khác ở 6 lượt của một
file driver vốn đã khác từ trước (394–416 lượt bản gốc chạy quá 20 s hoặc không in gì nên không so được); 300 chương trình fuzz × 6 thiết lập: 1.798/1.798 giống; fuzz xáo số dòng: 9 hạt giống,
2.492 lượt mỗi hạt, chỉ khác ở driver đó; fuzz de-inline 4.000/4.000 giống (hai lỗi sai hành vi tìm thấy khi mở rộng từ 1.000 đã sửa). Fuzz danh sách (cố tình oái oăm):
68/5.000 bị từ chối,
không ca nào sai hành vi. Fuzz chương trình tổng quát (vòng lặp hằng Luau trải phẳng, chuỗi nối, `not`/`and`/`or`,
nhiều giá trị trả về, closure bắt và ghi biến, `continue`, phương thức, thứ tự `pairs`, đệ quy, `...`, helper có cờ và
giá trị mặc định gọi với hằng; `-O2 -g1`, `-O2 -g0`, `-O1 -g1`, mỗi mức so với mã gốc ở cùng mức): 21.000/21.000 giống
(ba lỗi sai hành vi và một ca từ chối nó tìm ra đã sửa).

Giới hạn: `return a` / `else return b` ở cuối hàm không để lại dòng `end` nào, nên `else` vẫn in thiếu (952 so với 1.288 của mã gốc trên A);
tên biến bị giới hạn bởi thông tin: chỉ ~6% tên chung chung có tên thật xuất hiện trong ngữ cảnh.

## ×5

Không đạt và không thấy đường tới đó bằng các thuật toán hiện tại. Profile phẳng: 46% dựng hàm, 54% pass AST, không
hàm nào tự chiếm quá ~5%. Cho phần dựng hàm miễn phí hoàn toàn cũng chỉ ra ~×3,6, nên ý tưởng "parse bytecode như
ngôn ngữ" cho hàm không rẽ nhánh bị bỏ dựa trên profile, chưa làm prototype. Các hướng lớn đã đo riêng: đổi biểu
diễn `RcLocal` 3%, allocator 0–3%, bộ đếm không atomic 6%, cache lạnh 5%. Xem `performance/dead_ends.md`.

## Kiểm tra chất lượng đầu ra Luau

- [x] Đã bỏ bốn gợi ý đoán tên `player` chỉ dựa vào từ `Invoke`. Vẫn giữ gợi ý riêng cho `OnServerInvoke`. Bài kiểm `cargo test -p ast --lib learned_names::` bao phủ bốn tên hàm với một đến bốn tham số. Đã đối chiếu thêm bytecode Luau có và không có tên debug.
- [x] Khi hai nhánh lặp lại nhiều khối, Tovek thử dựng lại vùng chung có giới hạn. Chỉ chọn ứng viên qua kiểm tra quyền sở hữu và nhỏ hơn đáng kể. Một mẫu lớn giảm từ 121.651 xuống 7.745 dòng trên cùng bytecode, kết quả 1 và 16 luồng giống nhau. Bộ hồi quy 276 đầu vào không đổi output. Đã kiểm tra độc lập các closure giữ biến, có và không có nhánh thoát sớm.
- [x] Gợi ý tên từ nhãn gọi hàm, biến cộng dồn, cận vòng lặp và cách truy cập bảng. Giữ tên debug, từ chối nhãn có xung đột và tên suy từ một từ quá chung. Kiểm tra từng phạm vi của bộ mẫu 210 closure thay vì dựa vào số thứ tự tên tạm.
- [x] Ghép các nhánh `elseif` khi cùng kiểm tra một biến và từng nhánh đều thoát. Thử dựng nhánh dùng chung phần tiếp theo trước khi chuyển sang cách tổng quát cho đồ thị có vòng lặp. Ca hồi quy từ 294.922 dòng còn 92 dòng, giữ 14 `elseif` và đủ 15 vị trí gọi `peek()`. Toàn bộ workspace có 1.934 test qua, 1 test được đánh dấu bỏ qua.
- [x] Giới hạn việc nhân bản đoạn dùng chung trong nhiều vòng lặp lồng nhau. Đếm đúng kích thước sau khi ghép các khối trì hoãn, tránh duyệt lại hàm dài nếu mã chưa bị nhân bản. Chỉ nhận phương án phủ đủ các khối và vượt qua kiểm tra biến được giữ bởi closure. Hai mẫu lớn đều biên dịch lại được và cho kết quả giống nhau khi chạy 1 hoặc 16 luồng. Bộ kiểm Rust có 1.937 test qua và 1 test được đánh dấu bỏ qua.
- [x] T6 · Gộp chuỗi sao chép biến cục bộ thành phép gán nhiều giá trị, mỗi nhóm 4–6 biến. Giữ thứ tự nguồn khi giá trị ở vế phải đã bị ghi, trùng tên, khác binding hoặc có thông tin dòng gốc. Đã kiểm 84 lượt với hai cấu hình debug, callback và closure. Một mẫu dài giảm 4.703 dòng, khi tách ngược 978 nhóm thì khớp từng dòng. Cả 289 mẫu biên dịch lại được. Bộ Rust qua 1.941 test, 1 test bỏ qua.
- [x] T7 · Giữ số kết quả cố định khi trả về lời gọi builtin. Giữ riêng biến mà hàm đệ quy bắt theo giá trị khi gán lại, giữ tính khả biến của ô được closure dùng và giữ cách đặt chỗ của mảng, bảng khi biên dịch lại ở O0. Cùng phiên bản Luau 0.736 dùng trong CI, 28 lỗi so chéo mức tối ưu đã hết. Trong 1.962 lượt có 1.857 lượt khớp, 95 lượt phụ thuộc compiler và 10 lượt nằm ngoài phạm vi so sánh.
- [x] T8 · Thay biến tạm chỉ được khởi tạo nil đúng một lần bằng giá trị nil ở mỗi lần đọc. Giữ biến nguồn, tham số và biến được closure bắt. Thêm ngoặc cho vế trái có `not` khi so sánh. Chỉ rút gọn hai lần đọc điều kiện liền nhau nếu chúng chỉ cùng một biến. 281 source biên dịch lại được, thay đổi 15 file. Cảnh báo biến chưa gán giảm từ 72 xuống 0, cảnh báo thứ tự so sánh từ 9 xuống 0, cảnh báo điều kiện lặp từ 6 xuống 0.
- [x] T9 · Workspace Rust qua 1.952 test, bỏ qua 1. Kiểm tra thực thi qua 633 trường hợp, 25 trường hợp bị từ chối đúng dự kiến. Qua 1.023 lượt kiểm ngữ nghĩa, 1.030 lượt kiểm kích thước và cả hai bộ so bytecode theo từng file. Ở bộ đối chứng riêng, 1.793 cặp cho kết quả giống nhau, 41 cặp lỗi ở cả hai phía chưa thể kết luận.
- [x] T10 · Giữ lời gọi thông thường trong từng nhánh và tách phép toán phức tạp khỏi biểu thức trả về một dòng. Giữ cách xuống dòng của chuỗi so sánh, phép tính trong khai báo và các hàm đã khôi phục. Không thay đổi bộ tiêu chí. Cả 294 ca đều qua với mỗi phiên bản bytecode 9, 12 và 14, cùng 294 ca ở chế độ compact.
- [x] T11 · Khi các khối lồng nhau nằm trên cùng dòng đầu tiên, phép tính số dòng ở cuối khối có thể tràn. Dùng phép tính có kiểm tra cho khối lệnh, bảng và danh sách đối số. Đã tái hiện 15 lỗi bản debug, sau sửa qua 36/36 lượt so chéo trên hai mẫu vòng lặp. Qua 1.956 test Rust, bỏ qua 1. Ở bản release, 1.023 ca ngữ nghĩa qua, không có hồi quy trong 1.030 lượt kiểm kích thước hoặc hai bộ kiểm bytecode. Trên Windows, hai trong 358 test Python cần quyền tạo symbolic link.
- [x] T12 · Giữ cùng kết quả khi bật truy nguồn biến. Gắn vị trí bytecode theo giá trị khi gộp lệnh hoặc đưa nó trở lại thành câu lệnh riêng. Cả hai chế độ dùng cùng quy tắc truyền bản sao trong SSA và cùng cách đánh số tham số mà hàm con giữ lại. Chỉ thống kê từ chối mới cần thử cả helper không có vị trí phù hợp. Ghi các cạnh đổi tên theo thứ tự mã định danh.
- [x] Trên 294 file ở Luau 0.736, số source lệch giảm từ 23 về 0, báo cáo cũ lệch từ 32 về 0. Đối chiếu riêng đủ 16.918 vị trí lệnh của 1.602 hàm, cùng khối và cùng địa chỉ trước và sau, không có lệnh sau gộp thiếu vị trí. Đã kiểm tra 1 và 4 luồng, cache và chú thích rút gọn. Bản release giữ nguyên toàn bộ 281 source ở bộ deobf, qua 1.958 test Rust và bỏ qua 1.
- [x] T13 · Nhận đối số cho bytecode có tham số cố định ngay ở hàm gốc. Khai báo tham số từ `...` khi có số đối số cố định. Nếu còn có đuôi mở, dùng hàm bao để tách đuôi khỏi tiền tố và giữ đủ số kết quả. So sánh 6 dạng đầu vào nhân 9 cấu hình biên dịch và 5 bộ đối số trên VM Luau gốc. Trước đó 54/54 cấu hình lệch. Sau sửa, cả 270 lần gọi khớp. Hàm bao cho gốc vừa có tham số cố định vừa có đuôi mở có thêm một khung gọi, chưa đối chiếu các phép đọc stack.
- [x] T14 · Đo quyết định dừng sớm khi đạt điểm cố định và tách riêng helper chưa xét. Kiểm 294 file trên 1 và 4 luồng, source giống hệt và bộ đếm ổn định. Qua 1.960 test Rust, 1 test bỏ qua. Các nhóm đọc lại bytecode, đổi mức tối ưu, kiểm dấu lệnh, kiểm kích thước và 1.023 lượt ngữ nghĩa đều qua. Giữ nguyên 281 source trên bộ deobf.
- [x] T15 · Thu hẹp phạm vi khi một số biến hết lượt đọc, còn callback giữa chúng vẫn được dùng bên ngoài. Chỉ đưa khai báo ra trước khối, giữ nguyên vị trí khởi tạo và tác dụng phụ. Dừng khi tên xung đột, bắt theo giá trị, chính biến đó được đọc lúc khởi tạo hoặc có nhảy qua nhãn. Bảo toàn biến dùng ở điều kiện cuối vòng lặp.
- [x] T15 · Bốn đầu vào lớn biên dịch lại được ở O0, O1 và O2, cho cùng source ở 1 và 16 luồng. Đã tái hiện lỗi vượt 200 biến với cả bytecode gốc và bytecode v6. Chạy 54 lượt trên hai VM cho mẫu có thứ tự tác dụng, false, nil, số kết quả và danh tính closure. Bản release kiểm 284 source từ bộ deobf. Qua 1.964 test Rust, bỏ qua 1, qua 1.023 lượt ngữ nghĩa và 1.030 lượt kích thước. Hai test Python cần quyền tạo liên kết trên Windows.
- [x] T16 · Chia hàng cho bảng dài chỉ gồm số khi không có bố cục dòng gốc. Ngắt chuỗi nhị phân dài giữa các đơn vị đã mã hóa bằng \z của Luau. Giữ nguyên khoảng trắng đầu dòng bằng escape thập phân. Hai ví dụ từ 3.868 và 4.570 dòng còn 1.045 và 2.377 dòng, chiều dài dòng tối đa còn 107 ký tự. Kiểm từng phần tử của tám dãy số và 81.105 byte buffer sau khi biên dịch lại ở O0/O1/O2.
- [x] T16 · Kiểm 289 bytecode. Bốn file đổi cách trình bày, cả 12 lượt so trước và sau trên bốn file này giữ nguyên lệnh, chuỗi và hằng. Thông tin dòng có thể đổi. Kiểm dữ liệu tổng hợp trên 18 cấu hình của Luau 0.736 và 0.740. Workspace Rust qua 1.967 test, bỏ qua 1. Hai test Python cần quyền tạo liên kết trên Windows.
- [x] T17 · Khi nhiều biến nhận kết quả của `coroutine.yield`, dùng `resumeValue`, `resumeValue2` cho các biến chỉ gán một lần. Dữ liệu do lần resume kế tiếp gửi vào có thể là giá trị bất kỳ. Giữ nguyên cách đặt tên cho `coroutine.resume`, hàm khác trùng tên và lời gọi đứng trước một giá trị khác. Qua 1.968 test Rust, bỏ qua 1.
- [x] T17 · So hai bản release trên 289 bytecode. Với `--allow-certified-dispatcher` có 6 source chỉ đổi tên biến, cả 18 lượt biên dịch lại ở O0, O1, O2 với g0 cho bytecode giống hệt. Cả ba mẫu coroutine qua 1.500 phép kiểm giá trị, arity và resume trên VM độc lập. Với `--strict-no-synthetic-control`, cả hai bản cùng xuất được 288 mẫu và cùng từ chối 1 mẫu do còn goto/label. Hạn chế đó vẫn được theo dõi riêng.
- [x] T18 · Bỏ dòng trắng thừa trong thân rỗng của while, repeat và hai loại for. Giữ dấu đóng ở dòng kế tiếp để chú thích cuối tiêu đề không nuốt nó. Test lồng vòng tái hiện sai khác trước sửa. Workspace Rust qua 1.968 test, bỏ qua 1.
- [x] T18 · Đối chiếu 289 file với T17. 43 source chỉ đổi dòng trắng. 37 cặp biên dịch giống từng byte ở O0/O1/O2. Với sáu cặp còn lại, bộ nạp Luau xác định 120 trường `linedefined` thay đổi trên 18 lượt và toàn bộ phần khác trùng từng byte. Code đọc số dòng debug có thể thấy khác biệt. Cả 51 fixture một hàm qua kiểm hành vi độc lập trên năm phiên bản.
