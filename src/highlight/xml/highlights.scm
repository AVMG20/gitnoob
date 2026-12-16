; XML. Adapted from the tree-sitter-xml query; names follow the HTML query (tags, attributes,
; strings) so XML and HTML look alike.

(Comment) @comment

; Declaration and processing instructions

"xml" @keyword
["version" "encoding" "standalone"] @attribute
(EncName) @string
(VersionNum) @string
["yes" "no"] @boolean
(PI (PITarget) @keyword)
(PI) @embedded
(XmlModelPI "xml-model" @keyword)
(StyleSheetPI "xml-stylesheet" @keyword)
(PseudoAtt (Name) @attribute)
(PseudoAtt (PseudoAttValue) @string)

; Doctype

(doctypedecl "DOCTYPE" @keyword)
(doctypedecl (Name) @type)
["PUBLIC" "SYSTEM"] @keyword
(PubidLiteral) @string
(SystemLiteral) @string
(elementdecl "ELEMENT" @keyword (Name) @tag)
(AttlistDecl "ATTLIST" @keyword (Name) @tag)
(AttDef (Name) @attribute)
(GEDecl "ENTITY" @keyword (Name) @constant)
(PEDecl "ENTITY" @keyword (Name) @constant)
(EntityValue) @string
(NotationDecl "NOTATION" @keyword (Name) @constant)
["#REQUIRED" "#IMPLIED" "#FIXED" "#PCDATA"] @keyword

; Elements

(STag (Name) @tag)
(ETag (Name) @tag)
(EmptyElemTag (Name) @tag)
(Attribute (Name) @attribute)
(Attribute (AttValue) @string)
(EntityRef) @string.special
(CharRef) @string.special
(PEReference) @string.special
(CDSect (CDStart) @punctuation.special)
(CDSect "]]>" @punctuation.special)
(CDSect (CData) @string)

; Punctuation

["<?" "?>" "<!" "<" ">" "</" "/>"] @punctuation.bracket
(Attribute "=" @punctuation.delimiter)
["(" ")" "[" "]"] @punctuation.bracket
