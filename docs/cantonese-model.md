# 在 Handy 安裝粵語模型

照以下步驟，可在另一部 Mac 的 Handy 使用 [Qwen3-ASR 1.7B Cantonese HK](https://github.com/koelony/qwen3-asr-cantonese-hk) v2.1。過程只需下載模型，不用改程式碼，也不用登入 GitHub。

## 開始之前

- 已安裝 Handy 0.10.3 或以上版本，並至少開啟過一次。0.10.3 是實際測試過的版本。
- 預留約 4.5 GB 空間。安裝後模型佔 2.19 GB，其餘是下載時的暫存檔，完成後會自動刪除。
- 建議使用 Apple Silicon Mac。本文只在 M4 Max 測試過。

## 1. 下載並安裝

把整段指令貼到「終端機」執行。它會從本 repo 的 [Release](https://github.com/WingCH/Handy/releases/tag/model-qwen3-asr-1.7b-cantonese-hk-v2.1) 下載兩份檔案，合併後核對 SHA-256。核對成功才會把模型放進 Handy。

```bash
(
  set -e
  MODEL=Qwen3-ASR-1.7B-Cantonese-HK-transcribe-cpp-Q8_0.gguf
  SHA=d5f32755d39a97df4300cd469b9b301c097dd018f550f83ab552d4715a38735c
  URL=https://github.com/WingCH/Handy/releases/download/model-qwen3-asr-1.7b-cantonese-hk-v2.1
  DEST="$HOME/Library/Application Support/com.pais.handy/models"
  TMP=$(mktemp -d)
  trap 'rm -rf "$TMP"' EXIT
  curl -fL --retry 3 -o "$TMP/part-a" "$URL/$MODEL.part-a"
  curl -fL --retry 3 -o "$TMP/part-b" "$URL/$MODEL.part-b"
  cat "$TMP/part-a" "$TMP/part-b" > "$TMP/$MODEL"
  echo "$SHA  $TMP/$MODEL" | shasum -a 256 -c -
  mkdir -p "$DEST"
  mv "$TMP/$MODEL" "$DEST/"
  echo "安裝完成：$DEST/$MODEL"
)
```

最後一行出現「安裝完成」才算成功。若出現 `FAILED` 或 `curl` 錯誤，重新執行整段指令即可。

## 2. 在 Handy 選用

1. 打開 Handy 的「模型」頁。
2. 按模型列表左上方的「重新掃描」圖示。找不到圖示時，重新啟動 Handy。
3. 選擇 **Qwen3-ASR 1.7B Cantonese HK**，旁邊標示「自訂」。
4. 用快捷鍵說一句粵語，確認文字能正常貼上。

評分欄顯示「?」是正常的，因為 Handy 沒有為自訂模型評分。

## 支援的設定

| 設定                   | 是否支援                                                    |
| ---------------------- | ----------------------------------------------------------- |
| 自訂詞彙               | 支援                                                        |
| 語言選擇、自動偵測語言 | 支援                                                        |
| Context 提示詞         | 支援，但須使用 `codex/qwen-context-prompt` 分支建置的 Handy |
| 即時預覽、翻譯成英文   | 不支援，原版 Qwen3-ASR 1.7B 也一樣                          |

提示詞和自訂詞彙存在每部電腦的 Handy 設定內，不會跟模型一起安裝，須在新電腦重新輸入。

## 使用限制

作者只測試過約 30 秒以內的錄音，並提醒純普通話或純英文的效果可能不及原版。詳情見[作者的 Limitations](https://github.com/koelony/qwen3-asr-cantonese-hk#limitations)。

## 其他下載來源

如果本 repo 的 Release 無法下載，可從 [Hugging Face 的同一版本](https://huggingface.co/koelony/Qwen3-ASR-1.7B-Cantonese-HK-GGUF/tree/5ac783d9aea3e614c4aaed465c5c6cd9afabd209/transcribe-cpp)下載 `Qwen3-ASR-1.7B-Cantonese-HK-transcribe-cpp-Q8_0.gguf`。這是單一檔案，毋須合併，直接放進 `~/Library/Application Support/com.pais.handy/models/`。

## 授權

模型由 [Koelony](https://koelony.com) 發佈，採用 Apache-2.0 授權。Release 內的模型沒有修改，只因 GitHub 的單檔上限而分成兩份，並附有授權全文。
