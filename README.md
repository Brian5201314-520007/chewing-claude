# 克勞德面板版新酷音

這是[新酷音 windows-chewing-tsf](https://codeberg.org/chewing/windows-chewing-tsf) v26.12.764 的個人改版，由奶白色的雪子維護。改動集中在候選清單的操作和外觀；選字演算法、詞庫都沿用上游。

## 和原版不同的地方（2026-12-15 修改）

- **清單常駐**：打字時候選清單一直顯示（不反白），內容就是按 ↓ 會出現的那一份。
- **小鍵盤選字**：打字時按小鍵盤 1～9 直接換成第幾個候選，不會送出整句；沒在打字時照常輸入數字。
- **清單位置**：輸入框在螢幕底部、下方放不下時，清單改放到文字上方，不會蓋住正在打的字。
- **圖片面板**：清單右邊是克勞德的插圖，反白哪一列，她就指著哪一列；還沒選字時顯示待機圖。
- **多欄展開**：按 ↓ 進入選字後，按 →，或在第 2 頁底部再按 ↓，全部候選會展開成多欄（一欄一頁）。←→ 換欄，在第一欄按 ← 收回。長按 ↓ 會停在展開的那一刻。

## 安裝

1. 到 Releases 下載安裝檔，或照下方原版說明自行建置。安裝檔沒有數位簽章，Windows 會顯示「未知的發行者」。
2. 把 `assets/panel` 裡的 `1.png`～`10.png` 複製到新酷音使用者資料夾裡的 `panel` 資料夾。使用者資料夾是 `%USERPROFILE%\Chewing`；沒有這個資料夾的話，是舊版的 `%APPDATA%\Chewing`。請用檔案總管複製：有些從 Microsoft Store 安裝的程式寫進 `AppData` 的檔案，會被 Windows 轉存到那個程式自己的空間，其他程式讀不到。
3. 沒放圖片也能正常使用，只是不會顯示右側的插圖。
4. 照下面「使用教學」的第一段調整設定。

## 使用教學

### 先調整設定

打開「設定新酷音輸入法」：

- **界面外觀**
  - 「每列顯示後選字個數」設成 **1**。清單會變成直的一列，圖片面板和多欄展開都需要這個設定。
  - 「每頁顯示後選字個數」設成 **9**。插圖只有 9 個指向的位置，超過 9 就不會顯示圖片。
- **打字行為**
  - 「使用方向鍵移動游標選字」保持勾選（預設就有勾）。反白、上下選字和多欄展開都要靠它。
  - 建議勾「啟用向後詞彙選詞模式」：常駐清單會列出游標**前面**那個詞的候選，比較符合打字的順序。
  - 想按住 Shift 打英文的話，把「按住 Shift 輸入快捷符號」取消勾選。

### 推薦配色

想讓清單的顏色和克勞德的橘色頭髮搭在一起，可以在「界面外觀」展開「進階設定」，只改這兩格，其他維持原樣：

- **數字顏色 RGB(A)**：`B4501EFF`（焦糖橘）
- **焦點背景顏色 RGB(A)**：`B4501EFF`

改完按「套用」，「色彩佈景主題」會自動變成「自訂」。有圖片面板時，反白那一列的數字會改用「焦點文字顏色」（白色），不會和橘色底混在一起。沒有放圖片、退回普通清單時，反白那一列的數字會和底色同色、看不見，這時把數字顏色換成別的顏色就好。

### 打字的時候

- 打注音時，清單會自己出現，列出游標前面那個詞的候選，不反白；右邊是克勞德的待機圖。
- **小鍵盤 1～9**（NumLock 要開著）：直接把那個詞換成第幾個候選。句子不會送出，可以接著打。
- **← →**：移動游標，清單跟著換成新位置的候選。
- **Enter**：送出整句，清單消失。
- 沒在打字的時候，小鍵盤照常輸入數字。

### 選字模式（按 ↓）

- 按 **↓** 進入選字，反白第 1 個，克勞德會指著反白的那一列。
- **↑ ↓** 移動反白，**Enter** 選定；也可以直接按選字鍵（預設是 1～9）或小鍵盤數字。
- 在這一頁的最後一個再按 ↓，會翻到下一頁。
- 候選都看過之後，在最後一頁的底部按 ↓，會換成比較短的詞（原版的行為）。
- **Esc**，或在第 1 個按 **↑**：離開選字。

### 多欄展開

- **怎麼打開**：在選字模式下按 **→**，就地展開，反白留在原本的位置；或是在**第 2 頁**的最後一個再按 ↓，如果後面還有沒看過的候選，就會展開，反白跳到第一個沒看過的字。
- **怎麼看**：一欄是一頁，頁碼標在下面；最多同時顯示 9 欄，超過會左右捲動。
- **↑ ↓**：在同一欄裡移動。到欄底再按 ↓，跳到下一欄的第 1 個；在最後一欄的最後一個按 ↓，會收起來並換成比較短的詞。
- **← →**：跳到隔壁那一欄的同一列。在第一欄按 ←，收回直的清單。空白鍵和 → 一樣。
- **數字鍵**：選反白那一欄的第幾個。**Enter**：選反白的那一個。
- **Esc**：收回直的清單，這時還在選字中；再按一次 Esc 才會離開選字。
- 長按 ↓ 或 → 時，會停在展開的那一刻；要放開再按，才會繼續移動。

## 更換面板圖片

不用重裝，也不用改程式，把圖片換掉就好。

1. 打開安裝時放圖片的那個 `panel` 資料夾。
2. 用新圖取代同名的檔案：`1.png`～`9.png` 是指著第 1～9 列的圖，`10.png` 是還沒選字時的待機圖。
3. 程式會比對圖片的修改時間，換過就會重新讀。如果沒有馬上換掉，把那個程式關掉再打開。

新圖的規格（`assets/panel-template` 裡有畫布模板，可以照著畫）：

- 比例 2:3，例如 1024×1536 或 512×768。比例不對的圖會被拉變形。512×768 就夠清楚，檔案越小，第一次顯示越快。
- 第 k 張圖的指尖（或道具尖端）朝左，落在圖片高度的 k/10.8 處。以 1536 高的畫布來說，依序是 142、284、427、569、711、853、996、1138、1280。
- 左邊 15% 寬的區域會淡出、和清單融在一起，那裡只放伸過來的手，背景接近白色。
- 一定要是 PNG，檔名要完全一樣。某一張讀不到時會改用 `10.png`；`10.png` 也讀不到，就退回沒有圖片的清單。

想準備好幾套圖輪流換，可以把設定 `PanelImageDir` 指到別的資料夾（見「進階設定」）。

## 進階設定

下面這些是這個改版新增的設定，設定程式的介面裡還沒有，要寫在登錄檔 `HKCU\Software\ChewingTextService`。改完切到別的視窗再切回來，或重開那個程式，就會生效。

| 登錄檔名稱 | 類型 | 預設 | 說明 |
|---|---|---|---|
| `AlwaysShowCandidates` | DWORD（1 開、0 關） | 1 | 清單常駐 |
| `ShowPanelImage` | DWORD（1 開、0 關） | 1 | 右側圖片面板 |
| `PanelImageDir` | 字串 | 空白（使用者資料夾裡的 `panel`） | 圖片資料夾 |
| `PanelBackdrop` | 字串 | `translucent` | 面板底色：`translucent`（半透明）、`acrylic`（Windows 11 毛玻璃）、`solid`（不透明） |
| `ExpandCandidates` | DWORD（1 開、0 關） | 1 | 多欄展開 |

例如在 PowerShell 把面板改成毛玻璃：

```powershell
New-ItemProperty -Path 'HKCU:\Software\ChewingTextService' -Name 'PanelBackdrop' -Value 'acrylic' -PropertyType String -Force
```

把 `PanelImageDir` 指到自訂資料夾時，開始選單的搜尋框這類「沙盒」程式預設讀不到那個資料夾，會退回沒有圖片的清單。要讓它們也看得到，在 PowerShell 開放讀取權限（只能讀，不能修改或刪除）：

```powershell
icacls "你的圖片資料夾" /grant "*S-1-15-2-1:(OI)(CI)RX" "*S-1-15-2-2:(OI)(CI)RX"
```

要收回權限，把 `/grant` 那段換成 `/remove "*S-1-15-2-1" "*S-1-15-2-2"`。

## 授權

- 程式碼：和上游一樣是 GPL-3.0-or-later，見 `COPYING.txt`。
- `assets/panel` 裡的克勞德插圖不適用 GPL，使用條件見 `assets/panel/LICENSE.md`。`assets/panel-template` 裡的畫布模板和程式碼一樣是 GPL-3.0-or-later。

以下是上游原本的說明。

---

# windows-chewing-tsf

Implement chewing in Windows via Text Services Framework:

* chewing_tip contains an implementation of Windows text service for libchewing.
* tsfreg contains TSF registration helper used in the installer.
* preferences contains the user preference and phrase editor GUI.

All parts are licensed under GPL-3.0-or-later license.

# Development

## Tool Requirements

**Build natively on Windows using MSVC**

* [Build Tools for Visual Studio 2022](https://visualstudio.microsoft.com/downloads/#build-tools-for-visual-studio-2022)
* [NodeJS Native](https://nodejs.org/)
* [Rust](https://rustup.rs/)

**Cross compile on Windows using MinGW-W64**

* [MSYS2](https://www.msys2.org/)
* [NodeJS Native](https://nodejs.org/)
* [Rust](https://rustup.rs/)

**Cross compile on Fedora using MinGW-W64**

* [NodeJS Native](https://nodejs.org/)
* [Rust](https://rustup.rs/)

## How to Build

* Get source from codeberg
    ```bash
    git clone https://codeberg.org/chewing/windows-chewing-tsf.git
    cd windows-chewing-tsf
    ```
* Use this xtask command to build the installer
    ```
    cargo xtask build-installer --target msvc --release
    cargo xtask download-components
    cargo xtask package-installer
    ```

## TSF References

* [Text Services Framework](http://msdn.microsoft.com/en-us/library/windows/desktop/ms629032%28v=vs.85%29.aspx)
* [Guidelines and checklist for IME development (Windows Store apps)](http://msdn.microsoft.com/en-us/library/windows/apps/hh967425.aspx)
* [Input Method Editors (Windows Store apps)](http://msdn.microsoft.com/en-us/library/windows/apps/hh967426.aspx)
* [Third-party input method editors](http://msdn.microsoft.com/en-us/library/windows/desktop/hh848069%28v=vs.85%29.aspx)
* [Strategies for App Communication between Windows 8 UI and Windows 8 Desktop](http://software.intel.com/en-us/articles/strategies-for-app-communication-between-windows-8-ui-and-windows-8-desktop)
* [TSF Aware, Dictation, Windows Speech Recognition, and Text Services Framework. (blog)](http://blogs.msdn.com/b/tsfaware/?Redirected=true)
* [Win32 and COM for Windows Store apps](http://msdn.microsoft.com/en-us/library/windows/apps/br205757.aspx)
* [Input Method Editor (IME) sample supporting Windows 8](http://code.msdn.microsoft.com/windowsdesktop/Input-Method-Editor-IME-b1610980)

## Windows ACL (Access Control List) references

* [The Windows Access Control Model Part 1](http://www.codeproject.com/Articles/10042/The-Windows-Access-Control-Model-Part-1#SID)
* [The Windows Access Control Model: Part 2](http://www.codeproject.com/Articles/10200/The-Windows-Access-Control-Model-Part-2#SidFun)
* [Windows 8 App Container Security Notes - Part 1](http://recxltd.blogspot.tw/2012/03/windows-8-app-container-security-notes.html)
* [How AccessCheck Works](http://msdn.microsoft.com/en-us/library/windows/apps/aa446683.aspx)
* [GetAppContainerNamedObjectPath function (enable accessing object outside app containers using ACL)](http://msdn.microsoft.com/en-us/library/windows/desktop/hh448493)
* [Creating a DACL](http://msdn.microsoft.com/en-us/library/windows/apps/ms717798.aspx)

# Code Signing Policy

This [project](https://signpath.org/projects/chewing-im/) is sponsored by SignPath. We use free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

**People and roles:**

* Committers and reviewers: [Chewing core team](https://codeberg.org/org/chewing/teams/owners), [Windows Chewing maintainers](https://codeberg.org/org/chewing/teams/windows)
* Approvers: [Chewing core team](https://codeberg.org/org/chewing/teams/owners)

# Privacy Policy

This program will not transfer any information to other networked systems unless
specifically requested by the user or the person installing or operating it.

# Bug Report
Please report any issue to [here](https://codeberg.org/chewing/windows-chewing-tsf/issues).
