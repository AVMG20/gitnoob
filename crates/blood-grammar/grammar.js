// Blood (`.blood` files), for colours and folding only. It knows words, strings, comments, calls
// and blocks, not how they fit together: the language is young and changes often, and a flat
// grammar has little to get wrong when it does. Which word means what is in the app's
// `src/highlight/blood/highlights.scm`.
//
// I tried Rust's grammar first. It takes `sql"""..."""` for an empty string and code, and then
// reads the code after it as a string.
//
// After a change here: `npx tree-sitter-cli@0.25.10 generate --abi 14` in this folder, then delete
// what it writes besides `src/parser.c` and `src/tree_sitter/parser.h`.
export default grammar({
  name: "blood",
  extras: () => [/\s/],
  rules: {
    // A lone `}` is fine: a diff's hunk starts anywhere.
    source_file: ($) => repeat(choice($._item, "}")),

    _item: ($) =>
      choice(
        $.doc_comment,
        $.comment,
        $.raw_string,
        $.string,
        $.char,
        $.number,
        $.attribute,
        $.member,
        $.call,
        $.label,
        $.named,
        $.identifier,
        $.operator,
        $.punctuation,
        $.bracket,
        $.block,
      ),

    // What the editor folds, and what tells the brace that ends an interpolation.
    block: ($) => seq("{", repeat($._item), "}"),

    doc_comment: () => token(prec(1, /\/\/\/[^\n]*/)),
    comment: () => token(/\/\/[^\n]*/),

    // `"a $name ${an.expression("x")}"`, and the same between `"""`.
    string: ($) =>
      choice(
        seq('"', repeat(choice($._text, $.escape, $.interpolation)), token.immediate('"')),
        seq('"""', repeat(choice($._text, $.escape, $.interpolation, $._quote)), token.immediate('"""')),
      ),
    _text: () => token.immediate(prec(1, choice(/[^"\\$]+/, "$", "$$"))),
    _quote: () => token.immediate('"'),
    escape: () => token.immediate(/\\(u\{[0-9a-fA-F]*\}|x[0-9a-fA-F]{2}|[^\n])/),
    interpolation: ($) =>
      choice(token.immediate(prec(2, /\$[A-Za-z_][A-Za-z0-9_]*/)), seq(token.immediate(prec(2, "${")), repeat($._item), "}")),

    raw_string: () => token(choice(/r#"([^"]|"+[^"#])*"+#/, /r##"([^"]|"+[^"#]|"+#[^#])*"+##/)),
    char: () => token(/'(\\(u\{[0-9a-fA-F]*\}|x[0-9a-fA-F]{2}|[^\n])|[^'\\\n])'/),
    number: () => token(/0x[0-9a-fA-F_]+|0b[01_]+|0o[0-7_]+|[0-9][0-9_]*(\.[0-9][0-9_]*)?([eE][+-]?[0-9]+)?/),

    attribute: ($) => prec.right(seq("@", $.identifier, repeat(seq(token.immediate("."), $.identifier)))),

    // A name right before `(` or `<`: `clone()`, `Vec<T>`.
    call: ($) => seq($.identifier, token.immediate(prec(1, /[(<]/))),
    // `name:`, a field, a parameter or a labelled argument.
    label: ($) => seq($.identifier, token.immediate(prec(1, ":"))),
    // `test "name"` and `sql"..."`.
    named: ($) => prec(1, seq($.identifier, $.string)),
    // After a dot no word is a keyword.
    member: ($) => seq(".", choice($.identifier, $.call, $.number, $.block)),

    identifier: () => /[\p{L}_][\p{L}\p{N}_]*/,
    operator: () => token(choice("..", "..=", "->", "=>", /[-+*\/%=<>!&|^?~]/)),
    punctuation: () => /[,:;#$`\\]/,
    bracket: () => /[()\[\]]/,
  },
});
