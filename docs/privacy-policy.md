# Privacy policy / سياسة الخصوصية

Last updated: 23 December 2026. This file covers both the English and the Arabic text; they say the
same thing. The Google Play listing needs a public URL for this document before the app can be
published there.

---

## English

### What this app is

The unified inbox is an Android app that shows the messaging accounts **you own** in one place. You
connect an account by giving the app credentials issued by that provider (Meta, TikTok, Telegram).
The app talks to the provider for you; it is not a service that reads your messages for anyone else.

### What stays on your phone

- **Your messages.** The app keeps a copy of the conversations it has synced in a local database on
  the device, so the inbox opens without a network call.
- **Your accounts and settings.** Channel accounts, the theme you picked, per-account rules, muted
  conversations and notification choices.
- **Your keys.** The account key and every device key are sealed with a key held by the Android
  keystore before they are written to disk.

Nothing in this list is uploaded to us. There is no analytics SDK, no advertising SDK, no crash
reporter and no third-party tracker in the app.

### What passes through the relay

The app uses a small relay (a Cloudflare Worker in this repository) so that several of your devices
can see the same inbox.

- The relay carries **encrypted message envelopes** and the routing data needed to deliver them:
  which account, which channel, and a timestamp.
- The relay stores those envelopes until each of your devices has fetched them, then deletes them
  when the retention window in `relay/` expires.

**Be clear about the limit: the relay is not end to end encrypted.** It has to hold the account key
in order to hand it to a newly paired device, so an operator of the relay can read the message
content that passes through it. The project says this plainly in the README as well. If that is not
acceptable to you, run your own relay (the code is here) or use the app without multi-device sync.

Messages sent from the app go **from your device to the provider directly**; they do not pass through
the relay.

### What we do not do

- We do not sell data, and there is nothing to sell: we do not receive your messages.
- We do not use your messages to train models.
- We do not send you marketing mail.

### Your control

- Deleting a conversation deletes it from the device database.
- Revoking a device in the app rotates the account key, so the revoked device can no longer read
  envelopes it has not already fetched.
- Uninstalling the app removes the local database, the sealed keys and the settings. Envelopes still
  waiting in the relay for that device expire on their own.
- Deleting your account in the app removes the account row and its stored credentials from the
  device.

### Children

The app is not directed at children under 13.

### Contact

Open an issue on the project repository, or write to the address in the repository profile.

---

## العربية

### ما هو هذا التطبيق

«الصندوق الموحّد» تطبيق أندرويد يجمع حسابات المراسلة **التي تملكها أنت** في مكان واحد. تربط الحساب
بإعطاء التطبيق بيانات اعتماد يصدرها المزوّد (Meta أو TikTok أو Telegram). التطبيق يتحدّث مع المزوّد
نيابةً عنك، وليس خدمة تقرأ رسائلك لصالح طرف آخر.

### ما يبقى على هاتفك

- **رسائلك.** يحتفظ التطبيق بنسخة من المحادثات التي زامنها في قاعدة بيانات محلية على الجهاز، حتى
  يفتح الصندوق دون اتصال بالشبكة.
- **حساباتك وإعداداتك.** حسابات القنوات، والثيم الذي اخترته، وقواعد كل حساب، والمحادثات المكتومة،
  واختيارات الإشعارات.
- **مفاتيحك.** مفتاح الحساب وكل مفتاح جهاز يُخزَّنان مشفّرين بمفتاح يحتفظ به Android Keystore قبل
  كتابتهما على القرص.

لا شيء من هذه القائمة يُرفع إلينا. لا توجد مكتبة تحليلات ولا إعلانات ولا مُبلّغ أعطال ولا أي متتبّع
من طرف ثالث داخل التطبيق.

### ما يمرّ عبر الـrelay

يستخدم التطبيق relay صغيرًا (Cloudflare Worker داخل هذا المستودع) حتى ترى أجهزتك المتعددة الصندوق
نفسه.

- يحمل الـrelay **مغلّفات رسائل مشفّرة** وبيانات التوجيه اللازمة لتسليمها: أي حساب، وأي قناة، والوقت.
- يخزّن الـrelay هذه المغلّفات حتى يجلبها كل أجهزتك، ثم يحذفها عند انتهاء مدة الاحتفاظ المحددة في
  `relay/`.

**كن واضحًا بشأن الحدّ: الـrelay ليس مشفّرًا من الطرف إلى الطرف.** فهو يحتفظ بمفتاح الحساب ليعطيه
لجهاز جديد عند الربط، وبالتالي يمكن لمشغّل الـrelay قراءة محتوى الرسائل التي تمرّ عبره. المشروع يذكر
هذا صراحةً في README أيضًا. إن لم يكن ذلك مقبولًا لك، شغّل relay خاصًا بك (الكود موجود هنا) أو استخدم
التطبيق دون مزامنة الأجهزة.

الرسائل المرسلة من التطبيق تخرج **من جهازك إلى المزوّد مباشرة**، ولا تمرّ عبر الـrelay.

### ما لا نفعله

- لا نبيع بيانات، ولا يوجد ما نبيعه: نحن لا نستقبل رسائلك.
- لا نستخدم رسائلك لتدريب نماذج.
- لا نرسل بريدًا تسويقيًا.

### تحكّمك

- حذف محادثة يحذفها من قاعدة بيانات الجهاز.
- سحب أي جهاز من داخل التطبيق يبدّل مفتاح الحساب، فلا يستطيع الجهاز المسحوب قراءة مغلّفات لم يجلبها
  من قبل.
- إزالة التطبيق تحذف قاعدة البيانات المحلية والمفاتيح المشفّرة والإعدادات. المغلّفات المتبقية في
  الـrelay لذلك الجهاز تنتهي وحدها.
- حذف الحساب داخل التطبيق يزيل صفّ الحساب وبيانات اعتماده من الجهاز.

### الأطفال

التطبيق غير موجّه للأطفال دون 13 عامًا.

### التواصل

افتح issue في مستودع المشروع، أو راسل العنوان المذكور في صفحة المستودع.
