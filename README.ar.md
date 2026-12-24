<div dir="rtl">

<p align="center">
  <img src="screenshots/barqbeam-logo.png" alt="شعار BarqBeam" width="136" />
</p>

<h1 align="center">BarqBeam</h1>

<p align="center">
  <a href="README.md">English</a> · <b>العربية</b>
</p>

<p align="center">
  مدير تحميل لويندوز مكتوب بلغة Rust، مع دعم مدمج للوسائط.<br />
  بلا إعلانات · بلا فترة تجريبية · بلا تسجيل حساب · دون الحاجة إلى FFmpeg أو yt-dlp
</p>

<p align="center">
  <a href="https://github.com/qendral/barqbeam-releases/releases/latest"><img src="screenshots/badges/v9/latest-release.svg" alt="Latest Release" /></a><br />
  <sub><i>أحدث إصدار</i></sub><br /><br />
  <a href="https://github.com/qendral/barqbeam-releases/releases"><img src="screenshots/badges/v9/downloads.svg" alt="Total Downloads" /></a><br />
  <sub><i>إجمالي التحميلات</i></sub><br /><br />
  <img src="screenshots/badges/v2/platform.svg" alt="Windows 10/11 (x64)" /><br />
  <sub><i>ويندوز 10 / 11 (64 بت)</i></sub><br /><br />
  <img src="screenshots/badges/v6/installer.svg" alt="5.5 MB Installer" /><br />
  <sub><i>حجم المثبّت 5.5 MB</i></sub><br /><br />
  <img src="screenshots/badges/v2/engine.svg" alt="Rust + Tauri v2" /><br />
  <sub><i>Rust + Tauri v2</i></sub>
</p>

<p align="center">
  <a href="https://github.com/qendral/barqbeam-releases/releases/latest"><img src="screenshots/badges/v2/btn-download.svg" alt="Download for Windows x64" height="40" /></a>
  &nbsp;
  <a href="https://youtu.be/tR4X2Kdfq98"><img src="screenshots/badges/v2/btn-video.svg" alt="Watch Setup Guide" height="40" /></a>
</p>

<p align="center">
  <sub>تثبيت لكل مستخدم دون صلاحيات مدير · مثبّت عربي وإنجليزي · ظهر تحذير SmartScreen؟ <a href="#الأسئلة-الشائعة">اعرف السبب</a>.</sub>
</p>

<p align="center">
  <a href="#أبرز-المزايا">المزايا</a> ·
  <a href="#المقارنة-مع-idm">المقارنة</a> ·
  <a href="#صور-من-البرنامج">الصور</a> ·
  <a href="#البدء-السريع">البدء السريع</a> ·
  <a href="#الأمان-ومتطلبات-التشغيل">المتطلبات</a> ·
  <a href="#الأسئلة-الشائعة">الأسئلة الشائعة</a>
</p>

<p align="center">
  <img src="screenshots/voltget-home.png" alt="الواجهة الرئيسية لبرنامج BarqBeam" width="900" />
</p>

> جديد في [v1.1.0](https://github.com/qendral/barqbeam-releases/releases/tag/v1.1.0): أصبح VoltGet الآن باسم BarqBeam، وأُتيح الكود المصدري بالكامل تحت [رخصة MIT](LICENSE). تنقل الترقية تلقائياً سجل التحميلات والطوابير والإعدادات السابقة.

---

## أبرز المزايا

- قسّم التحميل على 1 إلى 32 جزءاً عبر HTTP `Range`. تتولّى الأجزاء المنتهية البايتات المتبقية من الأجزاء الأبطأ، ويعاد الاتصال المتعثر بعد 12 ثانية. يكتب كل اتصال البيانات مباشرة على القرص دون انتظار دمج عند النهاية.
- حمّل الوسائط من YouTube (بروتوكول SABR بصيغ MP4 وWebM حتى 4K/8K)، وHLS المشفّر بـ AES-128، وDASH، وMEGA، وقوائم التشغيل. يتولى محرك Rust المدمج دمج MP4 وWebM/EBML وتحويل TS إلى MP4 دون FFmpeg أو yt-dlp.
- جدّد أي رابط منتهي الصلاحية مع تحديث الكوكيز والترويسات، ثم استكمل التحميل من آخر بايت محفوظ.
- مرّر كوكيز جلستك الحالية في المتصفح واحفظ بيانات Basic Auth للمواقع التي تتطلب تسجيل دخول.
- التقط الفيديو ومقاطع Reels والصوت والصور والروابط عبر إضافة MV3 المدمجة لمتصفحات Chrome وEdge وBrave وFirefox. حدّد أي نص في الصفحة واضغط بزر الفأرة الأيمن لإرسال جميع الروابط بداخله إلى BarqBeam.
- عطّل الإضافة أو فعّلها لكل موقع على حدة متى فضّلت محمّل المتصفح الافتراضي.
- الصق أو اسحب نصوصاً من صفحات الويب تخفي الروابط خلف أسماء الملفات، وسيستخرج BarqBeam الروابط الفعلية تلقائياً.
- افتح Details لمتابعة شريط الأجزاء الحي وجدول يوضح حالة كل جزء أثناء التحميل.
- حمّل ملفاتك بمثبّت حجمه 5.5 MB ومحرك Rust يستهلك قرابة 10 MB من الذاكرة في مدير المهام. أغلق النافذة لتفريغ WebView2 بينما يستمر التحميل في شريط النظام.
- افحص التحديثات عند التشغيل، وأكّد التحميل قبل بدئه، وثبّتها داخل البرنامج. ينزّل البرنامج التحديث عبر 8 اتصالات ويتحقق من توقيع `minisign` قبل تشغيل المثبّت.
- نفّذ إيقاف الجهاز أو سكونه أو إسباته أو أمراً مخصّصاً بعد انتهاء قائمة التحميل. ويُفعَّل BarqBeam بصمت في الخلفية عند وصول الروابط.
- اقرأ أسماء الملفات من ترويسات HTTP وMIME، وانقل الملفات المكتملة، وصدّر قائمة التحميلات أو استوردها.
- بدّل بين العربية والإنجليزية والفارسية والصينية المبسّطة، مع دعم كامل لاتجاه RTL ومثبّت ثنائي اللغة.

---

## المقارنة مع IDM

| الميزة | BarqBeam | IDM | برامج Electron المعتادة |
| :--- | :---: | :---: | :---: |
| السعر والإعلانات | مجاني، بلا إعلانات أو فترة تجريبية | مدفوع بعد 30 يوماً | يختلف |
| حجم المثبّت | 5.5 MB | ~12 MB | 80 إلى 150 MB |
| المحرك الأساسي | Rust أصلي (يعمل في الخلفية) | C++ أصلي | Node / Chromium |
| الأجزاء المتوازية | من 1 إلى 32 مع توزيع تلقائي | حتى 32 | يختلف |
| دمج YouTube / HLS / DASH | مدمج دون FFmpeg | التقاط أساسي من المتصفح | يحتاج غالباً إلى yt-dlp وFFmpeg |
| تجديد الرابط المنتهي | مدمج | مدمج | غالباً غير متوفر |
| العربية ودعم RTL | في البرنامج والمثبّت | محدود | نادراً ما يكتمل |
| التحديث الموقّع داخل البرنامج | 8 اتصالات + `minisign` | تنبيه يدوي | اتصال واحد |
| صلاحيات مدير للتثبيت | غير مطلوبة | غالباً مطلوبة | يختلف |

---

## صور من البرنامج

| مشغّل YouTube (14 جودة) | الصفحة الرئيسية (شريط مصغّر) |
| :---: | :---: |
| ![واجهة YouTube مع BarqBeam](screenshots/voltget-youtube-watch.jpg) | ![الشريط المصغّر في الرئيسية](screenshots/voltget-youtube-home.jpg) |
| اختر صيغة MP4 أو WebM والجودة والحجم من المشغّل مباشرة. | يبقى بحجم مصغّر ولا يغطي أزرار المشغّل. |

### استهلاك المحرك الأساسي

<p align="center">
  <img src="screenshots/voltget-ram.png" alt="استهلاك ذاكرة BarqBeam" width="840" /><br />
  <sub>عملية <code>BarqBeam</code> الأساسية (محرك Rust) في مدير المهام (~10.0 MB من الذاكرة و0.2% من المعالج) أثناء تحميل بسرعة 2.3 Mbps. تشغّل النوافذ المفتوحة عمليات WebView2 منفصلة تُفرَّغ تلقائياً عند التصغير إلى شريط النظام.</sub>
</p>

---

## البدء السريع

1. حمّل أحدث ملف `BarqBeam_*_x64-setup.exe` من [صفحة الإصدارات](https://github.com/qendral/barqbeam-releases/releases/latest) وشغّله. لا يتطلب التثبيت صلاحيات مدير.
2. اتبع دليل الترحيب عند أول تشغيل لتفعيل الإضافة المدمجة في Chrome أو Edge أو Brave أو Firefox. أعد فتحه في أي وقت من Settings ← Extensions ← Watch video guide.
3. تفضّل الشرح المرئي؟ [شاهد فيديو الإعداد على YouTube](https://youtu.be/tR4X2Kdfq98).

---

## الأمان ومتطلبات التشغيل

| البند | التفاصيل |
| :--- | :--- |
| نظام التشغيل | ويندوز 10 / 11 (64 بت). يثبّت WebView2 تلقائياً إن لم يكن متوفراً. |
| حجم المثبّت | ~5.5 MB بنظام NSIS لكل مستخدم، دون صلاحيات مدير. |
| سلامة التحديثات | يُرفق كل إصدار بملف `.sig` يُتحقّق منه بمفتاح `minisign` العام المدمج قبل تشغيل المثبّت. |
| الترخيص | مفتوح المصدر تحت [رخصة MIT](LICENSE). |
| البيانات والخصوصية | بلا إعلانات أو حسابات أو تتبّع. تُحفظ التحميلات والإعدادات محلياً في SQLite. |

---

## الأسئلة الشائعة

<details>
<summary>لماذا يظهر تحذير Windows SmartScreen عند أول تثبيت؟</summary>
BarqBeam برنامج مستقل ولا يحمل بعد شهادة توقيع رقمي مدفوعة من نوع EV. اضغط More info ثم Run anyway عند التثبيت الأول. أما التحديثات اللاحقة فيُتحقّق منها عبر <code>minisign</code> قبل تشغيلها.
</details>

<details>
<summary>كيف تعمل التحديثات التلقائية؟</summary>
يفحص BarqBeam وجود إصدارات جديدة عند التشغيل ويعرض إشعاراً. اضغط عليه لفتح نافذة About وتأكيد التحميل. ينزّل البرنامج التحديث عبر 8 اتصالات، ويتحقق من توقيعه، ثم يثبّته داخلياً دون فتح المتصفح.
</details>

<details>
<summary>هل أحتاج إلى تحميل إضافة المتصفح بشكل منفصل؟</summary>
لا، فهي مضمّنة داخل مجلد تثبيت BarqBeam. افتح المجلد أو أعد مشاهدة فيديو الشرح في أي وقت من Settings ← Extensions.
</details>

<details>
<summary>هل يعمل BarqBeam على macOS أو Linux؟</summary>
ليس بعد. الإصدارات المتاحة حالياً مخصّصة لنظام Windows 10 / 11 (x64) فقط.
</details>

<details>
<summary>هل البرنامج مجاني ومفتوح المصدر؟</summary>
نعم. يعمل BarqBeam تحت <a href="LICENSE">رخصة MIT</a> مفتوحة المصدر، دون إعلانات أو حساب أو فترة تجريبية.
</details>

---

<p align="center">
  <sub>© 2026 BarqBeam · qendral · رخصة MIT</sub>
</p>

</div>
