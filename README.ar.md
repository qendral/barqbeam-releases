<div dir="rtl">

<p align="center">
  <img src="screenshots/voltget-logo.png" alt="VoltGet Logo" width="136" />
</p>

<h1 align="center">VoltGet</h1>

<p align="center">
  <a href="README.md">English</a> · <b>العربية</b>
</p>

<p align="center">
  <strong>مدير تحميل سريع وخفيف لويندوز بمحرك وسائط مدمج — مبني بـ Rust.</strong><br />
  بدون إعلانات · بدون فترة تجريبية · بدون تسجيل حساب · بدون الحاجة لـ FFmpeg أو yt-dlp
</p>

<p align="center">
  <a href="https://github.com/qendral/voltget-releases/releases/latest"><img src="screenshots/badges/v2/latest-release.svg" alt="Latest Release" /></a><br />
  <sub><i>أحدث إصدار</i></sub><br /><br />
  <a href="https://github.com/qendral/voltget-releases/releases"><img src="screenshots/badges/v2/downloads.svg" alt="Total Downloads" /></a><br />
  <sub><i>إجمالي التحميلات</i></sub><br /><br />
  <img src="screenshots/badges/v2/platform.svg" alt="Windows 10/11 (x64)" /><br />
  <sub><i>ويندوز 10 / 11 (64 بت)</i></sub><br /><br />
  <img src="screenshots/badges/v2/installer.svg" alt="5.4 MB Installer" /><br />
  <sub><i>حجم المثبّت 5.4 MB</i></sub><br /><br />
  <img src="screenshots/badges/v2/engine.svg" alt="Rust + Tauri v2" /><br />
  <sub><i>Rust + Tauri v2</i></sub>
</p>

<p align="center">
  <a href="https://github.com/qendral/voltget-releases/releases/latest"><img src="screenshots/badges/v2/btn-download.svg" alt="Download for Windows x64" height="40" /></a>
  &nbsp;
  <a href="https://youtu.be/tR4X2Kdfq98"><img src="screenshots/badges/v2/btn-video.svg" alt="Watch Setup Guide" height="40" /></a>
</p>

<p align="center">
  <sub>تثبيت بدون صلاحيات Administrator · مثبّت عربي وإنجليزي · ظهرلك تحذير SmartScreen؟ <a href="#الأسئلة-الشائعة">اعرف السبب</a>.</sub>
</p>

<p align="center">
  <a href="#لماذا-voltget">المميزات</a> ·
  <a href="#المقارنة-مع-idm">المقارنة</a> ·
  <a href="#صور-من-البرنامج">الصور</a> ·
  <a href="#البدء-السريع">البدء السريع</a> ·
  <a href="#الأسئلة-الشائعة">الأسئلة الشائعة</a>
</p>

<p align="center">
  <img src="screenshots/voltget-home.png" alt="الواجهة الرئيسية لبرنامج VoltGet" width="900" />
</p>

> **جديد في [v1.0.2](https://github.com/qendral/voltget-releases/releases/tag/v1.0.2):** تحديث تلقائي سريع على **8 أجزاء** مع تحقق توقيع **`minisign`** بدون متصفح، نافذة ترحيب مرتبة بعمودين مع مشغل فيديو الشرح، شريط أجزاء حيّ + جدول تفاصيل على طريقة IDM، رفع سقف الأجزاء إلى **32 جزء**، والأيقونة الكهربائية الجديدة.

---

## لماذا VoltGet

| | |
| :--- | :--- |
| ⚡ **تقسيم حتى 32 جزءاً** | اتصالات HTTP `Range` حقيقية بالتوازي مع **Work-Stealing ديناميكي** (الأجزاء المنتهية تساعد الأجزاء البطيئة)، وحماية من التعليق (`12s` Stall Guard)، وكتابة مباشرة بدون تجمّد دمج الملفات. |
| 🎬 **محرك وسائط مدمج** | دعم مباشر لـ **YouTube** (بروتوكول SABR حتى 4K/8K)، **HLS** مع **فك تشفير AES-128**، **DASH**، **MEGA**، وقوائم التشغيل — مع دمج MP4/WebM/TS مدمج بـ Rust بدون الحاجة لـ FFmpeg أو yt-dlp. |
| 🔄 **تجديد الرابط المنتهي** | بدّل الرابط المنتهي برابط جديد (مع تحديث الكوكيز والـ headers) واستكمل التحميل من آخر بايت بدون إعادة التحميل من الصفر. |
| 🔐 **الكوكيز وحسابات المواقع** | الإضافة تمرر كوكيز الجلسة الفعلية، والبرنامج يحفظ بيانات الدخول (Basic Auth) للروابط المحمية. |
| 🌐 **التقاط كل شيء بالماوس** | إضافة MV3 مدمجة مع المثبّت لمتصفحات **Chrome وEdge وBrave وFirefox** — تحميل الفيديوهات والـ **Reels** و**الصوتيات** و**الصور** والروابط، مع قائمة **كليك يمين ← تحميل كل الروابط المحددة**. |
| 📋 **استخراج ذكي للروابط** | انسخ أو اسحب أي جزء من صفحة ويب (حتى لو الروابط مخفية خلف أسماء الملفات) وسيستخرج VoltGet الروابط الحقيقية تلقائياً. |
| 📊 **عرض الأجزاء لحظياً** | شريط تقدم مقسّم + جدول تفصيلي لكل جزء داخل **Details ▾** بحركة ناعمة على الـ GPU. |
| 🪶 **خفة مذهلة** | حجم المثبّت **5.4 MB** ومحرك Rust يستهلك **~10 MB رام** فقط أثناء التحميل النشط — وعند إغلاق النافذة يتم تحرير WebView2 بالكامل مع بقاء التحميل في شريط المهام. |
| 🛡️ **تحديثات سريعة وموقّعة** | فحص تلقائي عند التشغيل مع تأكيد قبل التحميل، وتحميل على **8 أجزاء** مع تحقق **`minisign`** بدون فتح المتصفح. |
| 🌙 **أدوات احترافية مدمجة** | **إيقاف/سكون/إسبات الجهاز أو تشغيل أمر مخصّص** بعد انتهاء القائمة، **تعطيل الإضافة لموقع معيّن بضغطة واحدة**، إيقاظ صامت في الخلفية، تصحيح أسماء وامتدادات الملفات، و**تصدير/استيراد البيانات** ونقل الملفات. |
| 🌍 **4 لغات مع دعم RTL كامل** | الإنجليزية، **العربية**، **الفارسية**، والصينية المبسّطة. |

---

## المقارنة مع IDM

| الميزة | VoltGet | IDM | برامج Electron المعتادة |
| :--- | :---: | :---: | :---: |
| **السعر والإعلانات** | **مجاني بدون إعلانات أو فترة تجريبية** | مدفوع بعد 30 يوماً | متنوع |
| **حجم المثبّت** | **5.4 MB** | ~12 MB | 80–150 MB |
| **المحرك الأساسي** | **Rust أصلي (خفيف في الـ Tray)** | C++ أصلي | Node / Chromium |
| **الأجزاء المتوازية** | **1–32 + Work-Stealing** | حتى 32 | متنوع |
| **دمج YouTube / HLS / DASH** | **مدمج بدون FFmpeg** | محدود | غالباً يحتاج yt-dlp + FFmpeg |
| **تجديد الرابط المنتهي** | **مدمج** | مدمج | غالباً غير متوفر |
| **دعم العربية وRTL** | **كامل (التطبيق + المثبّت)** | محدود | نادر |
| **التحديث التلقائي الموقّع** | **8 أجزاء + `minisign`** | يدوي / نافذة | اتصال واحد |
| **صلاحيات Administrator** | **غير مطلوبة** | غالباً مطلوبة | متنوع |

---

## صور من البرنامج

| مشغّل YouTube — اختيار من 14 جودة | الصفحة الرئيسية — شريط عائم مدمج |
| :---: | :---: |
| ![واجهة YouTube مع VoltGet](screenshots/voltget-youtube-watch.jpg) | ![الشريط الصغير في الرئيسية](screenshots/voltget-youtube-home.jpg) |
| اختر الجودة والصيغة والحجم مباشرة من المشغّل | شريط أنيق مدمج لا يغطي أزرار المشغّل |

### استهلاك المحرك أثناء التحميل
<p align="center">
  <img src="screenshots/voltget-ram.png" alt="استهلاك رام VoltGet" width="840" /><br />
  <sub>عملية <code>VoltGet</code> الأساسية (محرك Rust) في مدير المهام (~10.0 MB رام و0.2% معالج) أثناء تحميل نشط بسرعة 2.3 Mbps. عند فتح نافذة الواجهة تعمل عمليات WebView2 منفصلة ويتم تفريغها تلقائياً عند التصغير إلى شريط المهام.</sub>
</p>

---

## البدء السريع

1. حمّل أحدث ملف **`VoltGet_*_x64-setup.exe`** من [صفحة الإصدارات](https://github.com/qendral/voltget-releases/releases/latest) وشغّله (لا يحتاج صلاحيات مدير).
2. اتبع **نافذة الترحيب** عند أول تشغيل (أو افتحها في أي وقت من **Settings → Extensions → Watch video guide**) لإضافة الإضافة المدمجة إلى Chrome أو Edge أو Brave أو Firefox.
3. تفضّل الشرح المرئي؟ [شاهد فيديو الإعداد على YouTube](https://youtu.be/tR4X2Kdfq98).

---

## الأمان ومتطلبات التشغيل

| البند | التفاصيل |
| :--- | :--- |
| **نظام التشغيل** | ويندوز 10 / 11 (64 بت) — يتم تثبيت WebView2 تلقائياً إن لم يكن موجوداً |
| **حجم المثبّت** | ~5.4 MB (تثبيت لكل مستخدم بدون صلاحيات Admin) |
| **أمان التحديثات** | كل تحديث مرفق بملف `.sig` ويُتحقق منه بمفتاح `minisign` العام قبل التشغيل |
| **الخصوصية** | بدون إعلانات أو حسابات أو تتبّع — كل بياناتك محفوظة محلياً في SQLite |

---

## الأسئلة الشائعة

<details>
<summary><strong>ليه بيظهر تحذير Windows SmartScreen عند أول تثبيت؟</strong></summary>
البرنامج مستقل ولا يحمل بعد شهادة EV Code Signing مدفوعة. اضغط <strong>More info ← Run anyway</strong> عند أول تشغيل. وكل التحديثات داخل البرنامج يتم التحقق منها تشفيرياً بـ <code>minisign</code> قبل تشغيلها.
</details>

<details>
<summary><strong>كيف تعمل التحديثات التلقائية؟</strong></summary>
يفحص VoltGet الإصدارات الجديدة تلقائياً عند التشغيل ويعرض إشعاراً — بالضغط عليه تفتح نافذة About لتأكيد التحميل. يتم تحميل التحديث على 8 أجزاء مع التحقق من التوقيع والتثبيت داخل البرنامج بدون فتح المتصفح.
</details>

<details>
<summary><strong>هل أحتاج لتحميل إضافة المتصفح بشكل منفصل؟</strong></summary>
لا — الإضافة موجودة بالفعل داخل مجلد البرنامج، وتقدر تفتح المجلد وتشاهد فيديو الشرح في أي وقت من <strong>Settings → Extensions</strong>.
</details>

<details>
<summary><strong>هل يعمل البرنامج على macOS أو Linux؟</strong></summary>
الإصدارات المنشورة حالياً مخصصة لـ <strong>Windows 10 / 11 (x64)</strong> فقط.
</details>

---

<p align="center">
  <sub>© 2026 VoltGet · qendral</sub>
</p>

</div>
