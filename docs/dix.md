# DIX — Chỉ số trí tuệ của decompiler Luau

DIX (Decompiler Intelligence Index) cho mỗi decompiler Luau một con số, làm theo cách của
các chỉ số tổng hợp cho mô hình ngôn ngữ: nhiều bài đánh giá độc lập, mỗi bài chấm 0–100
trên một bộ đầu vào đã chốt trước, chỉ số là trung bình của chúng. Tốc độ đo riêng, không
cộng vào chỉ số.

Mã nằm ở `scripts/dix.py`. Bộ fuzz mới nằm ở `scripts/emi_fuzz.py`.

## Chín bài đánh giá

| Bài | Nhóm | Đo gì | Bộ đầu vào |
|---|---|---|---|
| DIX-Run | Đúng | Đầu ra biên dịch lại rồi chạy cho y hệt bản gốc: lời in, giá trị trả về, lỗi, và từng lời gọi thư viện (tên, đối số, kết quả) | 210 chương trình benchmark của Luau × `-O0/-O1/-O2`, có thông tin dòng |
| DIX-Strip | Đúng | Như trên, bytecode không có thông tin debug | 210 chương trình ở `-O2 -g0` |
| DIX-Fuzz | Đúng | Như trên, chương trình sinh ngẫu nhiên có kiểu (`fuzz_roundtrip.py`) | 300 seed mới, mỗi seed một mức biên dịch |
| DIX-EMI | Đúng | Như trên, biến thể EMI của chương trình thật (`emi_fuzz.py`) | 2 biến thể mỗi chương trình, `-O2` có và không có debug |
| DIX-Valid | Bền | Có đầu ra, không treo, không crash, và đầu ra biên dịch lại được | Mọi đầu vào (2.111 tệp bytecode) |
| DIX-Struct | Đẹp | Cấu trúc giống mã gốc (`source_fidelity.py`, đã chuẩn hoá phong cách) | 171 module mã nguồn mở + 210 chương trình, `-O2 -g1` |
| DIX-Read | Đẹp | Dễ đọc so với mã gốc: tên tự sinh (đánh số theo vai trò như `v1`, `arg1`, `Argument1` hay theo kiểu như `num1`, `tbl1`, `Table1`), độ dài (chuỗi ngắt bằng `\z` tính một dòng), độ lồng, các mẫu xấu (vòng lặp chạy một lần, nhánh rỗng, `== true`, `not not`, `do` thừa) | như trên |
| DIX-Inline | Đẹp | Lời gọi mà Luau `-O2` đã inline, đầu ra gọi lại được: F1 giữa số lời gọi trong đầu ra và trong mã gốc, theo từng cặp (hàm gọi, hàm bị inline) lấy từ nhãn của trình biên dịch | các cặp có inline trong bộ trên |
| DIX-Names | Đẹp | Tên biến cục bộ của mã gốc mà đầu ra cũng khai báo (`-g1` không chứa tên biến) | như trên |

Đầu ra không biên dịch lại được thì được 0 điểm ở mọi bài nhóm Đẹp. Decompiler không thể
"ăn gian" bằng cách từ chối tệp khó.

## Cách tính điểm

- **Nhóm Đúng và Bền chấm theo độ tin cậy**, không theo tỉ lệ qua. Với decompiler, một đầu
  ra sai nguy hiểm hơn nhiều so với một đầu ra xấu: người đọc bị dẫn sai mà không biết.
  Điểm là xác suất **10 tệp liên tiếp đều đúng**: `100 × p¹⁰` với `p` là tỉ lệ qua (giống
  cách đo pass^k của τ-bench). Qua 98,3% được 84 điểm, 99,7% được 97, qua hết được 100.
  Tỉ lệ qua thô vẫn được ghi cạnh điểm (`pass_rates` trong `scores.json`).
- **Nhóm Đẹp chấm thẳng 0–100.**
- **Chỉ số DIX** là trung bình cộng của chín bài.
- **Chỉ số Holdout** là trung bình của DIX-Fuzz và DIX-EMI. Hai bộ này được sinh mới cho mỗi
  lần chốt đề, nên không decompiler nào được phát triển dựa trên chúng. Các bộ còn lại
  (chương trình benchmark, module công khai) Tovek đã dùng khi phát triển, tương tự chuyện
  "nhiễm đề" của benchmark LLM. Holdout là con số công bằng nhất khi so với decompiler khác.
- **Tốc độ** là trung vị thời gian một tệp, một luồng, gồm cả khởi động tiến trình. Với
  decompiler gọi qua API, con số gồm cả mạng nên chỉ để tham khảo.

## Chạy

```bash
L=target/tovek-v3-research
# 1. Chốt đề (một lần): biên dịch, chạy bản gốc lấy kết quả mẫu, sinh biến thể EMI, lấy nhãn inline.
python scripts/dix.py prepare --out RUN --bench $L/luau/bench --vendor $L/vendor \
    --public target/review-pr14-pr15/public15.tsv --compiler $L/luau-build/luau-compile.exe \
    --vm $L/vm-build/benchmark-vm.exe --ast $L/luau-build/luau-ast.exe \
    --labeled target/architecture-lab-7378e6a/label-build/luau-compile.exe
# 2. Cho từng decompiler dịch mọi đầu vào (có thể chạy nhiều lần, kết quả được giữ lại).
python scripts/dix.py collect --out RUN --tool "Tovek V3 Beta=path/luau-lifter.exe {input}"
python scripts/dix.py collect --out RUN --tool "luacid=http-raw https://api.luacid.dev/decompile" --rpm 55
python scripts/dix.py collect --out RUN --tool "lua.expert v2=http-json https://api.lua.expert/v1/decompile" --rpm 55
# 3. Chấm và in bảng (board.html và dix-scores.csv cho trang bảng xếp hạng nằm trong RUN).
python scripts/dix.py score --out RUN
python scripts/dix.py board --out RUN
```

Thêm một decompiler:

- **Chương trình dòng lệnh:** `--tool "Tên=lệnh {input}"`. `{input}` là đường dẫn tệp bytecode
  thô (như `luau-compile --binary` ghi ra, opcode không mã hoá). Nếu lệnh ghi ra tệp thì dùng
  `{output}`, nếu không thì lấy stdout.
- **Dịch vụ HTTP:** `http-raw URL` gửi thẳng các byte, `http-json URL` gửi
  `{"script": "<base64>"}`. `--rpm` giữ số lần gọi mỗi phút. Gặp lỗi 429 hay 5xx thì chờ
  đúng thời gian dịch vụ yêu cầu rồi thử lại.
- Decompiler chỉ nhận bytecode Roblox đã mã hoá opcode thì cần một lệnh bọc ngoài đổi định
  dạng trước khi gọi.

## Fuzz

Có hai bộ fuzz, bổ sung cho nhau:

- **`fuzz_roundtrip.py`** (đã có): sinh chương trình từ ngữ pháp có kiểu. Các họ cấu trúc
  lấy từ những lỗi từng gặp (biến bị closure giữ, metamethod, nhiều giá trị trả về, hàm phụ
  bị inline, ...). Có bộ thu nhỏ lỗi.
- **`emi_fuzz.py`** (mới): biến đổi chương trình thật theo kiểu EMI (Le và cộng sự, PLDI 2014).
  Năm phép chèn giữ nguyên những gì chương trình in ra nhưng làm đổi hẳn bytecode:
  - nhánh chết chép từ một câu lệnh phía trên;
  - lối thoát chết (`break`, `continue`, `return`);
  - vòng lặp chạy một lần;
  - nhánh bảo vệ;
  - biểu thức tách thành hàm phụ, để `-O2` inline lại và bộ khôi phục lời gọi phải tìm ra.

  `DIX_OFF` là một biến toàn cục mà chương trình không bao giờ gán: lúc chạy là `nil`, còn
  trình biên dịch không biết trước. Mỗi biến thể được chạy thử trước. Biến thể nào in khác
  chương trình gốc (ví dụ vì vị trí dòng trong thông báo lỗi) thì bị loại. Biến thể sai được
  thu về số phép chèn ít nhất vẫn còn sai.

  Ví dụ:

  ```bash
  python scripts/emi_fuzz.py --bench $L/luau/bench --compiler ... --vm ... --ast ... \
      --tool "path/luau-lifter.exe {input}" --variants 8 --operators 12 --seed 11 \
      --work target/emi --report target/emi.json
  ```

  Lần chạy đầu (8 biến thể × 211 chương trình, tối đa 12 phép chèn) tìm ra một lỗi sai mã
  có từ trước: vòng `repeat ... until` trong một hàm viết trải cả tệp mất lối thoát. Lỗi đã
  được sửa ở commit `1b84912`.

## Giới hạn

- Bộ thử là thư viện công khai và chương trình benchmark, chưa có script game Roblox thật, vì
  máy ảo dùng để kiểm không có API Roblox. Muốn đo trên script game thì thêm một bộ holdout
  riêng (bytecode cùng mã nguồn gốc) vào bước `prepare`.
- Điểm Read là heuristic có trọng số cố định (tên 35%, độ dài 25%, độ lồng 20%, mẫu xấu
  20%). Nó không thay được người đọc. Hướng tiếp theo là thêm một bài chấm bằng LLM theo
  từng cặp, như DecompileBench, kèm kiểm tra độ lệch giữa các lần chấm.
- DIX-Names thấp với mọi decompiler (khoảng 20–25), vì `-g1` không chứa tên biến cục bộ: bài
  này đo khả năng đoán tên, phần còn lại rất nhiều.
- Chạy thử chỉ chứng minh những đường mã thật sự được chạy tới.
