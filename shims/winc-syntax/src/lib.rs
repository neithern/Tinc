//! `tinc-app` 用的轻量 `winc-syntax` 桩实现。

/// 语法标记种类（与 `winc-app/src/theme.rs` 保持签名一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenKind {
    /// 正文。
    Text,
    /// 关键字。
    Keyword,
    /// 内建类型与函数。
    Builtin,
    /// 字符串。
    String,
    /// 数字。
    Number,
    /// 注释。
    Comment,
    /// 函数。
    Function,
    /// 宏。
    Macro,
    /// 装饰器与注解。
    Decorator,
    /// 属性名。
    Property,
    /// 插值起止符。
    Interpolation,
    /// 变量。
    Variable,
    /// 参数。
    Parameter,
    /// 常量。
    Constant,
    /// 命名空间与模块。
    Namespace,
    /// 运算符。
    Operator,
    /// 类型。
    Type,
    /// 转义。
    Escape,
    /// 标签。
    Tag,
    /// 属性。
    Attribute,
    /// 标题。
    Heading,
    /// 强调。
    Emphasis,
    /// 加粗。
    Strong,
    /// 链接。
    Link,
    /// 新增。
    Inserted,
    /// 删除。
    Deleted,
    /// 警告。
    Warning,
    /// 分隔符。
    Separator,
}

/// 语言描述占位结构（与 `winc-config` / `winc-app/src/theme.rs` 保持签名一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Language {
    /// 语言标识符。
    pub id: &'static str,
    /// 常见文件扩展名列表。
    pub extensions: &'static [&'static str],
    /// 单行注释前缀列表。
    pub line_comments: &'static [&'static str],
    /// 块注释起止定界符列表。
    pub block_comments: &'static [(&'static str, &'static str)],
    /// 块注释是否支持嵌套。
    pub nested_comments: bool,
    /// 触发自动缩进的尾字符列表。
    pub indent_after: &'static [char],
    /// 单引号是否表示字符串。
    pub single_quote_string: bool,
    /// 反引号是否表示字符串。
    pub backtick_string: bool,
    /// 是否支持三引号字符串。
    pub triple_quotes: bool,
    /// 包裹配对字符列表。
    pub surround: &'static [char],
    /// 标识符额外字符列表。
    pub name_chars: &'static [char],
}

/// 插件自定义语言元数据占位结构（供 `winc-config` 编译期兼容）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LanguageDefinition {
    /// 语言标识符。
    pub id: String,
    /// 语言显示名称。
    pub name: String,
    /// 继承的内置语言标识符。
    pub extends: Option<String>,
    /// 关联扩展名列表。
    pub extensions: Vec<String>,
    /// 关联完整文件名列表。
    pub file_names: Vec<String>,
    /// 单行注释前缀列表。
    pub line_comments: Vec<String>,
    /// 块注释起止定界符列表。
    pub block_comments: Vec<(String, String)>,
    /// 块注释是否支持嵌套。
    pub nested_comments: bool,
    /// 缩进单位。
    pub indent_unit: Option<String>,
    /// 触发自动缩进的尾字符列表。
    pub indent_after: Vec<char>,
    /// 单引号是否表示字符串。
    pub single_quotes: bool,
    /// 反引号是否表示字符串。
    pub backticks: bool,
    /// 是否支持三引号字符串。
    pub triple_quotes: bool,
    /// 包裹配对字符列表。
    pub surround: Vec<char>,
    /// 标识符额外字符列表。
    pub name_chars: Vec<char>,
}

/// 词法规则定义占位模块（供 `winc-config` 编译期兼容）。
pub mod definition {
    /// 语法定义中的编辑元数据占位结构。
    #[derive(Debug, Clone, Default)]
    pub struct Editing {
        /// 缩进单位。
        pub indent_unit: Option<String>,
        /// 触发自动缩进的尾字符串列表。
        pub indent_after: Vec<String>,
        /// 特性标志位列表。
        pub flags: Vec<String>,
        /// 包裹字符集合。
        pub surround: String,
        /// 标识符额外字符集合。
        pub name_chars: String,
    }

    /// 语法规则定义占位结构。
    #[derive(Debug, Clone, Default)]
    pub struct Def {
        /// 显示名称。
        pub name: String,
        /// 关联扩展名列表。
        pub extensions: Vec<String>,
        /// 关联完整文件名列表。
        pub files: Vec<String>,
        /// 单行注释前缀列表。
        pub line_comments: Vec<String>,
        /// 块注释起止定界符列表。
        pub block_comments: Vec<(String, String)>,
        /// 块注释是否支持嵌套。
        pub nested_comments: bool,
        /// 编辑元数据。
        pub editing: Editing,
    }
}

const fn stub_lang(id: &'static str, extensions: &'static [&'static str]) -> Language {
    Language {
        id,
        extensions,
        line_comments: &[],
        block_comments: &[],
        nested_comments: false,
        indent_after: &[],
        single_quote_string: false,
        backtick_string: false,
        triple_quotes: false,
        surround: &[],
        name_chars: &[],
    }
}

static PLAIN: Language = stub_lang("plain", &[]);
static PYTHON: Language = stub_lang("python", &["py"]);
static ZIG: Language = stub_lang("zig", &["zig"]);
static TERRAFORM: Language = stub_lang("terraform", &["tf"]);
static PHP: Language = stub_lang("php", &["php"]);
static TSV: Language = stub_lang("tsv", &["tsv"]);
static MARKDOWN: Language = stub_lang("markdown", &["md"]);

impl Language {
    /// 按给定文件名主干拼出代表文件名。
    pub fn file_name(&self, stem: &str) -> Option<String> {
        let ext = self.extensions.first()?;
        Some(format!("{stem}.{ext}"))
    }
}

/// 返回全部内置语言列表（纯终端桩实现为空）。
pub fn languages() -> &'static [&'static Language] {
    &[]
}

/// 按规范语言标识符查找内置语言（纯终端桩实现返回 `None`）。
pub fn by_id(_id: &str) -> Option<&'static Language> {
    None
}

/// 按名称或别名查找内置语言（纯终端桩实现返回 `None`）。
pub fn find(_name: &str) -> Option<&'static Language> {
    None
}

/// 按文件名识别语言；纯终端模式下仅保留少量别名后缀映射以兼容主题图标回退逻辑。
pub fn detect(name: &str) -> &'static Language {
    let ext = name
        .rsplit_once('.')
        .map_or("", |(_, e)| e)
        .to_ascii_lowercase();
    match ext.as_str() {
        "bzl" | "star" | "pyi" => &PYTHON,
        "zon" => &ZIG,
        "tftest" | "tfvars" => &TERRAFORM,
        "php5" | "phtml" => &PHP,
        "tab" => &TSV,
        "mkd" | "mkdn" => &MARKDOWN,
        _ => &PLAIN,
    }
}
