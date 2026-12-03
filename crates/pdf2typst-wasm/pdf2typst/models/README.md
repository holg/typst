# OCR models

PaddleOCR **PP-OCRv6 tiny** text detection and recognition models (Apache-2.0,
https://github.com/PaddlePaddle/PaddleOCR), converted to ONNX:

| File       | Model                 | Size   |
|------------|-----------------------|--------|
| `det.onnx` | `PP-OCRv6_tiny_det`   | 1.8 MB |
| `rec.onnx` | `PP-OCRv6_tiny_rec`   | 4.5 MB |
| `dict.txt` | its character set (6,904 characters, Latin incl. umlauts, CJK, symbols) | |

To regenerate them (or use the larger `PP-OCRv6_small_*` models), run
`../../fetch-models.sh`.
