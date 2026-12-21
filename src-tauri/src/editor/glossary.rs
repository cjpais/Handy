//! Port of `guard.py`, `fastcore.py` text cleanup helpers, and the active
//! `hooks/transcription` technical glossary.

use once_cell::sync::Lazy;
use regex::{Captures, Regex};
use std::collections::{HashMap, HashSet};

/// `ru.json` (variant -> canonical) ported from the active hooks directory.
const RU_GLOSSARY_TSV: &str = r###"гитхаб экшнс	GitHub Actions
гитхаб экшенс	GitHub Actions
github экшнс	GitHub Actions
опенэйай	OpenAI
опен эй ай	OpenAI
ви пи эс	VPS
впс	VPS
ишью	issue
ищью	issue
мейн	main
мэйн	main
дев	dev
гига эй эм	GigaAM
гигачат	GigaChat
гига чат	GigaChat
чат джипити	ChatGPT
чат гпт	ChatGPT
чатджипити	ChatGPT
гермес флит	Hermes Fleet
хермес флит	Hermes Fleet
запчек	ZapCheck
зап чек	ZapCheck
драйв ин	DriveIn
драйвин	DriveIn
чек ин	Чек-ин
чек-ин	Чек-ин
чекин	Чек-ин
телеграм мини апп	Telegram Mini App
телеграм мини ап	Telegram Mini App
telegram мини апп	Telegram Mini App
телеграм миниэпп	Telegram Mini App
ворктри	worktree
ворк три	worktree
ворк-три	worktree
work tree	worktree
гитхаб	GitHub
гит хаб	GitHub
гит-хаб	GitHub
кодекс	Codex
коудекс	Codex
пулл реквест	pull request
пул-реквест	pull request
пулреквест	pull request
пул реквест	pull request
pull реквест	pull request
пул рекуэст	pull request
пулл-реквест	pull request
мёрдж	merge
мердж	merge
мерж	merge
ребейз	rebase
ребэйз	rebase
ребазить	rebase
коммит	commit
комит	commit
бранч	branch
бренч	branch
форс пуш	force push
форспуш	force push
черри пик	cherry-pick
черри-пик	cherry-pick
черрипик	cherry-pick
стэш	stash
стеш	stash
реверт	revert
ревертнуть	revert
сквош	squash
сквошить	squash
конфликт	conflict
дифф	diff
диф	diff
репо	repo
реп	repo
код ревью	code review
кодревью	code review
код-ревью	code review
рефактор	refactor
рефакторинг	refactor
рефакторить	refactor
линтер	linter
форматтер	formatter
билд	build
бандл	bundle
дебаг	debug
дебажить	debug
брейкпоинт	breakpoint
юнит тест	unit test
юнит-тест	unit test
юниттест	unit test
интеграционный тест	integration test
интеграционные тесты	integration test
энд ту энд	end-to-end
e2e	end-to-end
енд ту енд	end-to-end
мок	mock
замокать	mock
стаб	stub
фикстура	fixture
фикстуры	fixture
си ай	CI
сиай	CI
си ди	CD
сиди	CD
пайплайн	pipeline
тайпскрипт	TypeScript
джаваскрипт	JavaScript
жс	JavaScript
свифт	Swift
котлин	Kotlin
питон	Python
пайтон	Python
раст	Rust
голанг	Go
гоу	Go
руби	Ruby
джава	Java
си плюс плюс	C++
сиплюсплюс	C++
реакт	React
вью	Vue
вю	Vue
некст джс	Next.js
некстжс	Next.js
некст	Next.js
накст	Nuxt
свелт	Svelte
тейлвинд	Tailwind
тэйлвинд	Tailwind
цсс	CSS
сиэсэс	CSS
хтмл	HTML
аштиэмэл	HTML
дом	DOM
вьюпорт	viewport
респонсив	responsive
адаптивный	responsive
вайрфрейм	wireframe
варифрейм	wireframe
макап	mockup
мокап	mockup
прототип	prototype
лейаут	layout
паддинг	padding
падинг	padding
маржин	margin
марджин	margin
дизайн систем	design system
дизайн-систем	design system
дизайнсистем	design system
фигма	Figma
аксесабилити	accessibility
эксесабилити	accessibility
эндпоинт	endpoint
эндпойнт	endpoint
апи	API
эй пи ай	API
рест	REST
графкуэл	GraphQL
граф кьюэл	GraphQL
графql	GraphQL
мидлварь	middleware
миддлварь	middleware
мидлвар	middleware
хэндлер	handler
хендлер	handler
контроллер	controller
сервис	service
репозиторий	repository
схема	schema
миграция	migration
вебхук	webhook
веб хук	webhook
авторизация	auth
аутентификация	auth
джей ви ти	JWT
джвт	JWT
оаус	OAuth
о ауф	OAuth
постгрес	Postgres
постгресс	Postgres
майсиквел	MySQL
майэскьюэл	MySQL
редис	Redis
рэдис	Redis
монга	MongoDB
монго	MongoDB
кликхаус	ClickHouse
эскьюэл	SQL
сиквел	SQL
квери	query
запрос	query
индекс	index
транзакция	transaction
кэш	cache
кеш	cache
шард	shard
шардинг	shard
реплика	replica
докер	Docker
кубернетес	Kubernetes
кубер	Kubernetes
k8s	Kubernetes
к8с	Kubernetes
под	pod
деплоймент	deployment
ингресс	ingress
ингрес	ingress
хелм чарт	Helm chart
хелмчарт	Helm chart
деплой	deploy
роллбэк	rollback
ролбек	rollback
ролл бек	rollback
раннер	runner
мониторинг	monitoring
дашборд	dashboard
алерт	alert
графана	Grafana
прометеус	Prometheus
прометей	Prometheus
терраформ	Terraform
авс	AWS
эй даблю эс	AWS
эс три	S3
лямбда	Lambda
и си два	EC2
джи си пи	GCP
эжур	Azure
азур	Azure
си ди эн	CDN
ди эн эс	DNS
ви пи эн	VPN
клод	Claude
клауд	Claude
клод код	Claude Code
эм си пи	MCP
эмсипи	MCP
опус	Opus
сонет	Sonnet
соннет	Sonnet
хайку	Haiku
элелем	LLM
эл эл эм	LLM
эмбеддинг	embedding
эмбединг	embedding
промпт	prompt
промт	prompt
токенайзер	tokenizer
токенизатор	tokenizer
контекст виндоу	context window
контекстное окно	context window
файн тюнинг	fine-tuning
файнтюнинг	fine-tuning
файн-тюнинг	fine-tuning
инференс	inference
раг	RAG
бэкенд	backend
бекенд	backend
бэк энд	backend
бэкэнд	backend
фронтенд	frontend
фронт энд	frontend
фронт-энд	frontend
фронтэнд	frontend
фулстек	fullstack
фулл стек	fullstack
фулл-стек	fullstack
девопс	DevOps
кью эй	QA
куа	QA
эс ар и	SRE
стендап	standup
стэндап	standup
ретро	retro
спринт	sprint
бэклог	backlog
беклог	backlog
скоуп	scope
эм ви пи	MVP
пи ар	PR
пи-ар	PR"###;

/// Ordinary Russian words that must never be rewritten by the glossary even
/// though a phonetic variant may appear in `ru.json`.
const NEGATIVE_EXCLUSIONS: &[&str] = &[
    "дом",
    "под",
    "сиди",
    "сервис",
    "запрос",
    "схема",
    "индекс",
    "конфликт",
    "реп",
    "дев",
    "мок",
    "миграция",
    "реплика",
    "транзакция",
    "авторизация",
    "аутентификация",
    "адаптивный",
    "прототип",
    "опус",
    "сонет",
    "хайку",
    "ретро",
    "стендап",
    "прометей",
    "контроллер",
    "ребазить",
    "ревертнуть",
    "сквошить",
    "рефакторить",
    "дебажить",
    "замокать",
    "гоу",
    "вью",
    "вю",
    "клауд",
    "ревью",
    "промпт",
    "промт",
    "рефакторинг",
    "шардинг",
    "репозиторий",
    "ещё",
    "еще",
    "ищу",
    "мархи",
    "линер",
    "настойки",
];

const EXTRA_ALIASES: &[(&str, &str)] = &[
    ("merge", "мёрж|мёрш|мерш|омерш|омерж|мэрдж|мэрж"),
    (
        "merge request",
        "мерж реквест|мердж реквест|мёрдж реквест|мерж-реквест|merge реквест",
    ),
    ("Git", "гит"),
    ("git merge", "гит мерж|гит мердж|гит мерш|git мерж"),
    ("push", "пуш"),
    ("git push", "гит пуш"),
    ("git pull", "гит пул"),
    ("git status", "гит статус"),
    (
        "pull request",
        "пулл-реквест|пул риквест|пулл риквест|пул реквэст|пуллреквест|пул request|poolrequest|pullrequest",
    ),
    ("PR", "пи эр|пиэр"),
    ("CI/CD", "си ай си ди|сиай сиди|си ай сиди|сиайсиди|ci cd"),
    ("GitHub", "гитхабе|гитхаба|гит хабе|гит хаба|гитхабу"),
    ("GitLab", "гитлаб|гит лаб|гитлабе"),
    (
        "worktree",
        "ворк трии|ворк три|ворктри|ворк тре|уорктри|уорк три",
    ),
    ("rebase", "рибейз|рибэйз|ребейс"),
    ("squash", "сквэш"),
    ("commit", "каммит|коммитт"),
    ("dev", "дэв"),
    ("prod", "прод"),
    ("staging", "стейджинг|стэйджинг"),
    ("production", "продакшен|продакшн"),
    ("deploy", "диплой|деплай|диплай"),
    ("hotfix", "хот фикс|хотфикс|хот-фикс"),
    ("bugfix", "багфикс|баг фикс"),
    ("feature flag", "фича флаг|фича-флаг|фичефлаг"),
    ("ревью", "ревьюв"),
    ("issues", "ишьюс|ишьюз|ишьюсы|ишьюзы"),
    ("issue", "ишью|ищью|ишю"),
    ("frontend", "фронт енд|фронт-енд"),
    ("backend", "бэк енд|бэк-энд|бек энд"),
    ("TypeScript", "тайп скрипт"),
    ("JavaScript", "джава скрипт"),
    ("Next.js", "некст джи эс|некст джиэс"),
    ("Node.js", "нод джс|ноуд джс|нода джс|нод джи эс"),
    ("React Native", "реакт нейтив|реакт нэйтив"),
    ("API", "эйпиай|апиай"),
    ("REST API", "рест апи|рест эй пи ай"),
    ("MCP", "эм си пи|эм-си-пи"),
    ("MCP-сервер", "эм си пи сервер|эмсипи сервер|mcp сервер"),
    ("Codex", "коудэкс|кодэкс|коудексе"),
    ("Claude Code", "клауд код|клод коуд|клауд коуд"),
    ("ChatGPT", "чат джипи ти|чат джи пи ти|чат жпт"),
    (
        "Telegram Mini App",
        "телеграм мини эпп|телеграм мини апп|телеграм мини-апп",
    ),
    ("Docker Compose", "докер композ|докер компоуз"),
    (
        "PostgreSQL",
        "постгрес ку эль|постгрес кью эл|постгрес эскьюэл",
    ),
    ("Kubernetes", "куберниц|кубернетис"),
    ("WebSocket", "вебсокет|веб сокет"),
    ("localhost", "локалхост|локал хост"),
    ("смержи", "смерджи|смёрджи|смёржи|смержи|смерши|смержни|с мержи"),
    ("смержить", "смерджить|смёрджить|смёржить|смершить"),
    ("замержи", "замерджи|замёрджи|замерши"),
    ("закоммить", "закомить|за коммить|за комить"),
    ("запушь", "запуш|за пушь"),
    ("задеплой", "за деплой|задиплой|задеплай"),
    ("запушить", "за пушить"),
    ("заревьюй", "за ревьюй|заревьюи"),
];

const EXTRA_DIRECT: &[(&str, &str)] = &[
    ("ролбэк", "rollback"),
    ("кубернетс", "Kubernetes"),
    ("kubernets", "Kubernetes"),
    ("cubernets", "Kubernetes"),
    ("кьюбернитс", "Kubernetes"),
    ("бэкинд", "backend"),
    ("фронтинд", "frontend"),
    ("фронтинг", "frontend"),
    ("юнит тесты", "unit tests"),
    ("юнит-тесты", "unit tests"),
    ("юниттесты", "unit tests"),
    ("юниттест", "unit test"),
    ("е два е", "e2e"),
    ("и ту и", "e2e"),
    ("плейрайт", "Playwright"),
    ("плейврайт", "Playwright"),
    ("пулл риквэст", "pull request"),
    ("код ревию", "code review"),
    ("код ревьюв", "code review"),
    ("гитхаб экшен", "GitHub Actions"),
    ("гитхаб экшенз", "GitHub Actions"),
    ("гит хаб экшнс", "GitHub Actions"),
    ("докер компоус", "Docker Compose"),
    ("докер компос", "Docker Compose"),
    ("кибернетс", "Kubernetes"),
    ("джей эс он", "JSON"),
    ("джей эс о эн", "JSON"),
    ("джейсон файл", "JSON-файл"),
    ("тайп чек", "typecheck"),
    ("пул реквесты", "pull requests"),
    ("пул-реквесты", "pull requests"),
    ("пулл реквесты", "pull requests"),
    ("мерж конфликт", "merge conflict"),
    ("мердж конфликт", "merge conflict"),
    ("гит диф", "git diff"),
    ("гит дифф", "git diff"),
    ("гит лог", "git log"),
    ("гит ребейз", "git rebase"),
    ("гит коммит", "git commit"),
    ("гит чекаут", "git checkout"),
    ("гит пулл", "git pull"),
    ("хот фикс", "hotfix"),
    ("фича флаги", "feature flags"),
    ("редис кеш", "Redis cache"),
    ("тайп скрипте", "TypeScript"),
    ("свифт юай", "SwiftUI"),
    ("телеграм мини эп", "Telegram Mini App"),
    ("фаст апи", "FastAPI"),
    ("фаст эй пи ай", "FastAPI"),
    ("эн пи эм", "npm"),
    ("энпиэм", "npm"),
    ("эн пи икс", "npx"),
    ("пи эн пи эм", "pnpm"),
    ("нпм", "npm"),
    ("нода джей эс", "Node.js"),
    ("веб сокеты", "WebSockets"),
    ("чат джи пи ти", "ChatGPT"),
    ("опен эйай", "OpenAI"),
    ("клоуд код", "Claude Code"),
    ("гига ам", "GigaAM"),
    ("смерджить", "смержить"),
    ("закомичу", "закоммичу"),
    ("закомитить", "закоммитить"),
    ("задиплоить", "задеплоить"),
    ("задеплаить", "задеплоить"),
    ("за деплоить", "задеплоить"),
];

const EXTRA_DIRECT_2: &[(&str, &str)] = &[
    ("пул реквист", "pull request"),
    ("пулл реквист", "pull request"),
    ("пол реквист", "pull request"),
    ("докер-компоус", "Docker Compose"),
    ("докер-компоуз", "Docker Compose"),
    ("бикенда", "бэкенда"),
    ("бикенд", "backend"),
    ("макос", "macOS"),
    ("мак ос", "macOS"),
    ("мак о эс", "macOS"),
    ("макось", "macOS"),
    ("опен сорс", "open-source"),
    ("опенсорс", "open-source"),
    ("опен сорсные", "open-source"),
    ("опенсорсные", "open-source"),
    ("опен сорсный", "open-source"),
    ("опенсорсный", "open-source"),
    ("тетри код", "T3 Code"),
    ("тетри-код", "T3 Code"),
    ("ти три код", "T3 Code"),
    ("т3 код", "T3 Code"),
    ("т-код", "T3 Code"),
    ("т код", "T3 Code"),
    ("тэ-код", "T3 Code"),
    ("тэ код", "T3 Code"),
    ("т три код", "T3 Code"),
    ("т 3 код", "T3 Code"),
    ("т3-код", "T3 Code"),
    ("т-3 код", "T3 Code"),
    ("т-три код", "T3 Code"),
    ("т-три", "T3 Code"),
    ("ти-три код", "T3 Code"),
    ("ти-три-код", "T3 Code"),
    ("титри код", "T3 Code"),
    ("титрикод", "T3 Code"),
    ("тетрикод", "T3 Code"),
    ("промpt", "промпт"),
    ("промп", "промпт"),
    ("промт", "промпт"),
    ("промта", "промпта"),
    ("промты", "промпты"),
    ("промтов", "промптов"),
    ("промтом", "промптом"),
    ("промте", "промпте"),
    ("проптинг", "промптинг"),
    ("промтинг", "промптинг"),
    ("проптинга", "промптинга"),
    ("промтинга", "промптинга"),
    ("голосового вода", "голосового ввода"),
    ("эм эл икс", "MLX"),
    ("эмэлэкс", "MLX"),
    ("квен 3", "Qwen3"),
    ("квен три", "Qwen3"),
    ("квен 4б", "Qwen3-4B"),
    ("пи стек", "pstack"),
    ("пи стэк", "pstack"),
    ("пистек", "pstack"),
    ("пистэк", "pstack"),
    ("пэстаг", "pstack"),
    ("пэстек", "pstack"),
    ("пестек", "pstack"),
    ("хэнди", "Handy"),
    ("хенди", "Handy"),
    ("антропик", "Anthropic"),
    ("джемини", "Gemini"),
    ("виспер", "Whisper"),
    ("уиспер", "Whisper"),
    ("элэлэм", "LLM"),
    ("ллм", "LLM"),
    ("кв кэш", "KV cache"),
    ("кв кеш", "KV cache"),
    ("кей ви кэш", "KV cache"),
    ("суб агент", "субагент"),
    ("саб агент", "субагент"),
    ("сабагент", "субагент"),
    ("скил", "скилл"),
    ("скилы", "скиллы"),
    ("скилов", "скиллов"),
    ("про валидировать", "провалидировать"),
    ("про валидируй", "провалидируй"),
    ("по тестить", "потестить"),
    ("от рефакторить", "отрефакторить"),
    ("за рефакторить", "зарефакторить"),
    ("смерджил", "смержил"),
    ("смёрджил", "смержил"),
    ("смерджим", "смержим"),
    ("задиплоил", "задеплоил"),
    ("закомитил", "закоммитил"),
    ("закомитим", "закоммитим"),
    ("комиты", "коммиты"),
    ("рибейзнуть", "ребейзнуть"),
    ("ребэйзнуть", "ребейзнуть"),
    ("вью джс", "Vue"),
    ("вью джи эс", "Vue"),
    ("интеграционные тесты", "integration tests"),
    ("фикстуры", "fixtures"),
    ("хомбрю", "Homebrew"),
    ("хоумбрю", "Homebrew"),
    ("рейкаст", "Raycast"),
    ("рэйкаст", "Raycast"),
    ("спотлайт", "Spotlight"),
    ("файндер", "Finder"),
    ("икскод", "Xcode"),
    ("икс код", "Xcode"),
    ("айклауд", "iCloud"),
    ("эйрподс", "AirPods"),
    ("аирподс", "AirPods"),
    ("ямл", "YAML"),
    ("эс эс эйч", "SSH"),
    ("ссш", "SSH"),
    ("эскьюлайт", "SQLite"),
    ("пнпм", "pnpm"),
    ("хай три д", "Hi3D"),
    ("хай 3д", "Hi3D"),
    ("хай 3d", "Hi3D"),
    ("хайтрид", "Hi3D"),
    ("хай три ди", "Hi3D"),
    ("локал кб", "local-kb"),
    ("локал-кб", "local-kb"),
    ("прдеф", "PR в dev"),
    ("астра 6 и 3", "Astra 6.3"),
    ("астры 6 и 3", "Astra 6.3"),
    ("астрой 6 и 3", "Astra 6.3"),
];

// ---------------------------------------------------------------------------
// guard.py
// ---------------------------------------------------------------------------

static FILLER_SIG: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)\b(?:э+м+|э{2,}|ну|ммм+|типа|короче)\b").expect("filler regex"));
static KAK_BY: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)\bкак\s+бы\b").expect("kak by regex"));
static LEADING_O: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)(^|[.!?]\s+)о,\s+").expect("leading o regex"));
static REPEAT_PAIR: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\b([а-яёa-z]{1,16})\s*,?\s+([а-яёa-z]{1,16})\b").expect("repeat regex")
});
static SIGNATURE_TOKEN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"\d+(?:[.,:]\d+)*|[\w]+|[^\s.,!?:;—–-]").expect("signature token regex")
});
static Q_WORDS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\b(как|кто|почему|зачем|где|сколько|ли|можно|можем|можешь|что|когда|какой|какая|какое|какие|каких|какую|куда|откуда|кому|кого|чем|стоит|есть|будет|будем|нужно|надо|получится|разве|неужели|нормально)\b",
    )
    .expect("question word regex")
});
static NEGATION_WORD: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)\b(?:нет|да|не|нельзя|ни|только|без|кроме)\b").expect("negation regex")
});
static CHECKED_LEAD: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)^(?:короче|ну|типа),\s+([а-яё])").expect("checked lead regex"));
static QUESTION_START: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)^(?:как|почему|зачем|где|сколько|когда|можно ли|можем|можно|стоит ли|есть ли)\b",
    )
    .expect("question start regex")
});

static SAFETY_PATTERNS: Lazy<Vec<Regex>> = Lazy::new(|| {
    [
        r#"`[^`]*`|«[^»]*»|"[^"]*""#,
        r"https?://\S+|\b[\w/-]+(?:\.[\w/-]+)+\b",
        r"[-+−]?\d+(?:[.,:]\d+)*%?",
        r"[\w-]+@[\w.-]+",
        r"\n+",
    ]
    .into_iter()
    .map(|pattern| Regex::new(pattern).expect("safety regex"))
    .collect()
});

fn remove_kak_by(input: &str) -> String {
    const EXCLUDED: &[&str] = &[
        "ты",
        "вы",
        "я",
        "мы",
        "он",
        "она",
        "они",
        "это",
        "тут",
        "здесь",
        "там",
        "ни",
        "не",
    ];
    let mut out = String::with_capacity(input.len());
    let mut last = 0;
    for found in KAK_BY.find_iter(input) {
        out.push_str(&input[last..found.start()]);
        let rest = input[found.end()..].trim_start();
        let next = rest
            .split(|ch: char| !ch.is_alphabetic())
            .next()
            .unwrap_or("")
            .to_lowercase();
        if EXCLUDED.contains(&next.as_str()) {
            out.push_str(found.as_str());
        } else {
            out.push(' ');
        }
        last = found.end();
    }
    out.push_str(&input[last..]);
    out
}

fn collapse_repeated_words(input: &str) -> String {
    let mut current = input.to_string();
    loop {
        let mut out = String::with_capacity(current.len());
        let mut last = 0;
        let mut changed = false;
        for captures in REPEAT_PAIR.captures_iter(&current) {
            let whole = captures.get(0).expect("whole match");
            let first = captures.get(1).expect("first word").as_str();
            let second = captures.get(2).expect("second word").as_str();
            if first.to_lowercase() != second.to_lowercase() {
                continue;
            }
            out.push_str(&current[last..whole.start()]);
            out.push_str(first);
            last = whole.end();
            changed = true;
        }
        if !changed {
            return current;
        }
        out.push_str(&current[last..]);
        current = out;
    }
}

pub fn signature(text: &str) -> Vec<String> {
    let mut value = remove_kak_by(text);
    value = FILLER_SIG.replace_all(&value, " ").into_owned();
    value = LEADING_O.replace_all(&value, "$1").into_owned();
    value = collapse_repeated_words(&value);
    value = value
        .to_lowercase()
        .chars()
        .map(|ch| if ch == 'ё' { 'е' } else { ch })
        .collect();
    SIGNATURE_TOKEN
        .find_iter(&value)
        .map(|found| found.as_str().to_string())
        .collect()
}

pub fn safe(original: &str, candidate: &str) -> bool {
    if candidate.is_empty() || signature(original) != signature(candidate) {
        return false;
    }
    for pattern in SAFETY_PATTERNS.iter() {
        let left: Vec<&str> = pattern.find_iter(original).map(|m| m.as_str()).collect();
        let right: Vec<&str> = pattern.find_iter(candidate).map(|m| m.as_str()).collect();
        if left != right {
            return false;
        }
    }
    let original_q = original.matches('?').count();
    let candidate_q = candidate.matches('?').count();
    if original_q > candidate_q || (candidate_q > original_q && !Q_WORDS.is_match(original)) {
        return false;
    }
    if NEGATION_WORD.is_match(original) {
        let negated: Vec<String> = NEGATION_WORD
            .find_iter(original)
            .map(|m| m.as_str().to_lowercase())
            .collect();
        let revised: Vec<String> = NEGATION_WORD
            .find_iter(candidate)
            .map(|m| m.as_str().to_lowercase())
            .collect();
        if negated != revised {
            return false;
        }
    }
    true
}

pub fn checked(original: &str, candidate: &str) -> String {
    if !safe(original, candidate) {
        return original.to_string();
    }
    let mut revised = CHECKED_LEAD
        .replace(candidate, |captures: &Captures<'_>| {
            captures
                .get(1)
                .map(|letter| letter.as_str().to_uppercase())
                .unwrap_or_default()
        })
        .into_owned();
    if QUESTION_START.is_match(&revised)
        && revised
            .chars()
            .last()
            .is_some_and(|ch| ch.is_alphanumeric())
        && !revised.contains(['.', '!', '?'])
    {
        revised.push('?');
    }
    revised
}

// ---------------------------------------------------------------------------
// Dictated pause cleanup (active hooks/transcription)
// ---------------------------------------------------------------------------

const FILLER_BASE: &str =
    r"(?:э+(?:[-‑–]э+)*(?:[-‑–]?м+)?|м{3,}|м(?:[-‑–]м)+|у(?:м{2,}|-м+)|uh+m*|um+|хм+)";

static FILLER_RE: Lazy<Regex> =
    Lazy::new(|| Regex::new(&format!(r"(?i)\b{FILLER_BASE}\b")).expect("hook filler regex"));
static UM_HELPER: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)\bум([ ,]+)(давай|сделай|проверь|можно|нужно|открой|запусти|добавь|покажи|убери|создай|я|мы)\b",
    )
    .expect("um helper regex")
});
static WORD_MENTION: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!(
        r"(?i)\b(?:букв[ауы]|звук|слово|символ|удали|убери|убирать|напиши|переменная)\s+(?:{FILLER_BASE}|ум)\b"
    ))
    .expect("word mention regex")
});
static ONLY_FILLER: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!(r"(?i)^\s*(?:{FILLER_BASE}(?:[, ….!?]+\s*|\s*))+$"))
        .expect("only filler regex")
});
static LEADING_FILLER: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!(
        r"(?i)(^\s*|[.!?]\s+)(?:{FILLER_BASE}\b[, …:]*\s*)+([а-яё]?)"
    ))
    .expect("leading filler regex")
});
static TRAILING_FILLER: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!(r"(?i)(?:,? +{FILLER_BASE})+([.!?…]* *)$")).expect("trailing filler regex")
});
static MID_FILLER: Lazy<Regex> = Lazy::new(|| {
    Regex::new(&format!(r"(?i)(?:,? +{FILLER_BASE})+[, …]+")).expect("mid filler regex")
});
static PUNCT_EXCLAIM: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"([!?])([А-ЯЁ])").expect("punct exclaim regex"));
static PUNCT_PERIOD: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"([а-яё])(\.)([А-ЯЁ](?:[а-яё]|\b))").expect("punct period regex"));

pub fn clean_dictated_pauses(line: &str) -> String {
    if line.is_empty()
        || line.contains("://")
        || line.contains('`')
        || line.starts_with('/')
        || line.starts_with("$ ")
        || line.starts_with("git ")
    {
        return line.to_string();
    }
    if !FILLER_RE.is_match(line) && !UM_HELPER.is_match(line) {
        return line.to_string();
    }
    if WORD_MENTION.is_match(line) {
        return line.to_string();
    }
    if ONLY_FILLER.is_match(line) {
        return String::new();
    }
    let mut value = UM_HELPER.replace_all(line, "эм$1$2").into_owned();
    value = LEADING_FILLER
        .replace_all(&value, |captures: &Captures<'_>| {
            let prefix = captures.get(1).map_or("", |m| m.as_str());
            let first = captures
                .get(2)
                .map(|m| m.as_str().to_uppercase())
                .unwrap_or_default();
            format!("{prefix}{first}")
        })
        .into_owned();
    value = TRAILING_FILLER.replace_all(&value, "$1").into_owned();
    value = MID_FILLER.replace_all(&value, " ").into_owned();
    value
}

pub fn fix_punctuation_spacing(text: &str) -> String {
    if text.contains("://") || text.contains('`') {
        return text.to_string();
    }
    let value = PUNCT_EXCLAIM.replace_all(text, "$1 $2");
    PUNCT_PERIOD.replace_all(&value, "$1$2 $3").into_owned()
}

// ---------------------------------------------------------------------------
// Technical glossary (active hooks/transcription)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct Glossary {
    terms: HashMap<String, String>,
    slang_regex: Regex,
}

impl Default for Glossary {
    fn default() -> Self {
        Self::new()
    }
}

impl Glossary {
    pub fn new() -> Self {
        let mut terms: HashMap<String, String> = HashMap::new();
        for line in RU_GLOSSARY_TSV.lines() {
            if let Some((variant, canonical)) = line.split_once('\t') {
                if !variant.is_empty() {
                    terms.insert(variant.to_lowercase(), canonical.to_string());
                }
            }
        }
        let negative: HashSet<&str> = NEGATIVE_EXCLUSIONS.iter().copied().collect();
        for word in &negative {
            terms.remove(*word);
        }
        for (name, aliases) in EXTRA_ALIASES {
            for alias in aliases.split('|') {
                terms.insert(alias.to_lowercase(), (*name).to_string());
            }
        }
        for (variant, canonical) in EXTRA_DIRECT {
            terms.insert(variant.to_lowercase(), (*canonical).to_string());
        }
        for (variant, canonical) in EXTRA_DIRECT_2 {
            terms.insert(variant.to_lowercase(), (*canonical).to_string());
        }
        let mut keys: Vec<&String> = terms.keys().collect();
        keys.sort_by(|a, b| {
            b.chars()
                .count()
                .cmp(&a.chars().count())
                .then_with(|| a.cmp(b))
        });
        let alternatives = keys
            .iter()
            .map(|key| regex::escape(key))
            .collect::<Vec<_>>()
            .join("|");
        let slang_regex = Regex::new(&format!("(?i)(?:{alternatives})")).expect("glossary regex");
        Self { terms, slang_regex }
    }

    pub fn terms(&self) -> &HashMap<String, String> {
        &self.terms
    }

    pub fn lookup(&self, word: &str) -> Option<&str> {
        self.terms.get(&word.to_lowercase()).map(String::as_str)
    }

    fn rewrite(
        &self,
        label: &str,
        pattern: &str,
        replacement: &str,
        target: &str,
        text: &str,
        hits: &mut Vec<(String, String)>,
    ) -> String {
        let regex = Regex::new(pattern).expect("technical pattern");
        let updated = regex.replace_all(text, replacement).into_owned();
        if updated != text && !target.is_empty() {
            hits.push((label.to_string(), target.to_string()));
        }
        updated
    }

    fn slang(&self, text: &str, hits: &mut Vec<(String, String)>) -> String {
        let mut out = String::with_capacity(text.len());
        let mut last = 0;
        for found in self.slang_regex.find_iter(text) {
            let start = found.start();
            let end = found.end();
            let prev_ok = text[..start]
                .chars()
                .next_back()
                .is_none_or(|ch| !(is_word_char(ch) || matches!(ch, '/' | '@' | '.' | '-')));
            let next_ok = text[end..]
                .chars()
                .next()
                .is_none_or(|ch| !(is_word_char(ch) || matches!(ch, '/' | '-')));
            if !(prev_ok && next_ok) {
                continue;
            }
            out.push_str(&text[last..start]);
            let word = found.as_str();
            let replacement = self
                .terms
                .get(&word.to_lowercase())
                .map(String::as_str)
                .unwrap_or(word);
            let result = if replacement.chars().next().is_some_and(is_cyrillic_lower)
                && word.chars().next().is_some_and(|ch| ch.is_uppercase())
            {
                let mut chars = replacement.chars();
                let first = chars
                    .next()
                    .map(|ch| ch.to_uppercase().collect::<String>())
                    .unwrap_or_default();
                format!("{first}{}", chars.as_str())
            } else {
                replacement.to_string()
            };
            if result != word {
                hits.push((word.to_string(), result.clone()));
            }
            out.push_str(&result);
            last = end;
        }
        out.push_str(&text[last..]);
        out
    }

    /// Apply the `technical()` rewrites and dictionary from the active hook.
    pub fn technical(&self, text: &str) -> (String, Vec<(String, String)>) {
        let mut hits = Vec::new();
        let mut t = text.to_string();
        t = self.rewrite(
            "merge повтор",
            r"(?i)\b(?:о?м[еёэ]р(?:дж|ж|ш)|merge)\s*[.,]?\s+merge\b|\bо?м[еёэ]р(?:дж|ж|ш)\.merge\b",
            "merge",
            "merge",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "пиар команда",
            r"(?i)\b(смержи|смерджи|смерши|открой|создай|проверь|закрой|мержи|этот|новый) пиар\b",
            "$1 PR",
            "PR",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "дев ветка",
            r"(?i)\b(в|из|на|ветка|ветку|ветке|ветки) дев(\s+(?:в|и|после|затем|потом|до)\b|[.,!?]|$)",
            "$1 dev$2",
            "dev",
            &t,
            &mut hits,
        );
        t = self.slang(&t, &mut hits);
        t = self.rewrite(
            "кодекс закон",
            r"(?i)\b(уголовный|гражданский|трудовой|семейный|налоговый|жилищный) Codex\b",
            "$1 кодекс",
            "кодекс",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "геплей",
            r"(?i)\b(проверь|запусти|запустим|проверить) (?:геплей|гиплей|гепла)\b",
            "$1 deploy",
            "deploy",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "пиар действие",
            r"(?i)\b(проверь|создай|открой|закрой|смержи|мержи|смержить) пиар\b",
            "$1 PR",
            "PR",
            &t,
            &mut hits,
        );
        // `(?<=\w)\.(?=[А-ЯЁ][а-яё])` -> ". "
        if let Ok(regex) = Regex::new(r"(\w)\.([А-ЯЁ][а-яё])") {
            t = regex.replace_all(&t, "$1. $2").into_owned();
        }
        t = self.rewrite(
            "деплей",
            r"(?i)\b(запусти|проверь|запустим|проверить|успешный|последний|после) деплей\b",
            "$1 deploy",
            "deploy",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "ти три код",
            r"(?i)\b(в|из|для|про|на|у) (?:тетри|ти[- ]?три|т[- ]?3|тэ?)[- ]?код[аеу]?\b",
            "$1 T3 Code",
            "T3 Code",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "мержи",
            r"(?i)\b(после|до|для) мержи\b",
            "$1 мержа",
            "мержа",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "междев",
            r"(?i)\bдо\s+(?:междев|междэф|междеф)\b",
            "до мержа в dev",
            "до мержа в dev",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "меж в дев",
            r"(?i)\bдо\s+(?:меж(?:а|ов|ор|ды|и)?|мёржа?)\s+(?:в\s+)?(?:деф|дэф|дев)\b",
            "до мержа в dev",
            "до мержа в dev",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "до межа",
            r"(?i)\bдо\s+меж(?:ов|ор|ды|а)\b",
            "до мержа",
            "до мержа",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "замеры",
            r"(?i)\bи\s+замеры\s+в\s+д[еэ]ф\b",
            "и замержи в dev",
            "и замержи в dev",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "дэф ветка",
            r"(?i)\b(перейди|пушь|запушь|смержи|мержи|замержи|влей|переключись) (в|на) д[еэ]ф\b",
            "$1 $2 dev",
            "dev",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "пэ эр",
            r"(?i)\b(смержи|смержить|мержи|открой|проверь|закрой|создай) (?:пэ эр|пиар|пи ар|пр)(\s+\d|\s+в\s+(?:main|dev)\b|[.!?]|$)",
            "$1 PR$2",
            "PR",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "ишу",
            r"(?i)\b(создай|создать|закрой|закрыть|открой|открыть|заведи|завести|посмотри|проверь|провалидируй|провалидируем|список|все|открыт\w*|закрыт\w*|нов\w*|этот|эту|эти|наши|типа)\s+(?:ишь|ишу)\b",
            "$1 issue",
            "issue",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "дефо",
            r"(?i)\b(в|на|до)\s+дефо\b",
            "$1 dev",
            "dev",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "дефах",
            r"(?i)\b(сделаем|сделать|заливай|лей|влей|мержи|смержи)\s+в\s+дефах\b",
            "$1 в dev",
            "dev",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "ишки",
            r"(?i)\bс\s+помощью\s+(?:ишки|яишки)\b",
            "с помощью ИИ",
            "с помощью ИИ",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "ранере",
            r"(?i)\bна\s+ранере\b",
            "на раннере",
            "на раннере",
            &t,
            &mut hits,
        );
        t = self.rewrite(
            "бэдэшке",
            r"(?i)\bв\s+бэдэшке\b",
            "в БД",
            "в БД",
            &t,
            &mut hits,
        );
        (t, hits)
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn is_cyrillic_lower(ch: char) -> bool {
    matches!(ch, 'а'..='я' | 'ё')
}

static PERSONAL_SECRET: Lazy<Regex> = Lazy::new(|| {
    Regex::new(
        r"(?i)(?:парол|пасворд|ключ доступа|код подтверждения|код из смс|токен|секрет|passw|api[ _-]?key|bearer|secret|seed phrase|private key|sk-|gh[pousr]_|https?://|@|\d{5}|[a-zA-Z0-9_+-]{32})",
    )
    .expect("personal secret regex")
});

pub fn matches_secret(text: &str) -> bool {
    PERSONAL_SECRET.is_match(text)
}

pub fn secret_regex() -> &'static Regex {
    &PERSONAL_SECRET
}

/// Replace the spoken "эм си пи" with MCP in code contexts.
pub fn replace_spoken_mcp(text: &str) -> String {
    static RE: Lazy<Regex> =
        Lazy::new(|| Regex::new(r"(?i)\bэм[ -]си[ -]пи\b").expect("spoken mcp regex"));
    RE.replace_all(text, "MCP").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guard_preserves_meaning_and_negations() {
        assert_eq!(
            checked("Ну, проверь логи", "Проверь логи."),
            "Проверь логи."
        );
        assert_eq!(checked("Не трогай main", "Трогай main"), "Не трогай main");
        assert_eq!(checked("Всё ок", "Все ок."), "Все ок.");
    }

    #[test]
    fn guard_capitalizes_after_lead_and_adds_question_mark() {
        assert_eq!(
            checked("ну, проверь логи", "короче, проверь логи"),
            "Проверь логи"
        );
        assert_eq!(
            checked("можно ли запушить", "можно ли запушить"),
            "можно ли запушить?"
        );
    }

    #[test]
    fn glossary_rewrites_code_terms_and_keeps_ordinary_words() {
        let glossary = Glossary::new();
        let (out, _) = glossary.technical("ну проверь гитхаб экшенс и кубернетс");
        assert!(out.contains("GitHub Actions"), "{out}");
        assert!(out.contains("Kubernetes"), "{out}");
        let (plain, _) = glossary.technical("дом под сиди сервис запрос схема индекс конфликт");
        assert_eq!(plain, "дом под сиди сервис запрос схема индекс конфликт");
        assert_eq!(glossary.lookup("промпт"), None);
        assert_eq!(glossary.lookup("промт").as_deref(), Some("промпт"));
    }

    #[test]
    fn glossary_respects_word_and_path_boundaries() {
        let glossary = Glossary::new();
        let untouched = "файл /tmp/гитхаб/ekhen и гитхаб-репозиторий";
        let (out, _) = glossary.technical(untouched);
        assert_eq!(out, untouched);
        let (changed, _) = glossary.technical("открой гитхаб");
        assert_eq!(changed, "открой GitHub");
    }

    #[test]
    fn dictated_pause_cleanup_removes_fillers_but_keeps_words() {
        assert_eq!(
            clean_dictated_pauses("эм, ну, проверь логи"),
            "Ну, проверь логи"
        );
        assert_eq!(clean_dictated_pauses("эм, проверь логи"), "Проверь логи");
        assert_eq!(clean_dictated_pauses("Эм, это пример"), "Это пример");
        assert_eq!(clean_dictated_pauses("напиши слово эм"), "напиши слово эм");
        assert_eq!(clean_dictated_pauses("ну, давай"), "ну, давай");
        assert_eq!(clean_dictated_pauses("обычный текст"), "обычный текст");
    }
}
