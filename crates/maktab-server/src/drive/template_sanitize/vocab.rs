//! The elements and attributes a template may contain, by namespace.
//!
//! `keep` is copied, `unwrap` is replaced by its children, and `drop` is removed with
//! everything inside it: it names markup that is understood and deliberately left out
//! (revisions, people, links, fields, extension lists). Anything else is refused, so a
//! construct nobody has judged never reaches a published template.

use super::xml::{NS_A, NS_P, NS_PIC, NS_W, NS_WP, NS_WPG, NS_WPS, NS_X};
use std::collections::BTreeSet;
use std::sync::OnceLock;

pub(super) enum Act {
    Keep,
    Unwrap,
    Drop,
    Refuse,
}

pub(super) struct Vocab {
    pub ns: &'static str,
    keep: BTreeSet<&'static str>,
    unwrap: BTreeSet<&'static str>,
    drop: BTreeSet<&'static str>,
    attrs: BTreeSet<&'static str>,
    drop_attrs: BTreeSet<&'static str>,
    text: BTreeSet<&'static str>,
}

impl Vocab {
    pub fn element(&self, name: &str) -> Act {
        if self.keep.contains(name) {
            Act::Keep
        } else if self.unwrap.contains(name) {
            Act::Unwrap
        } else if self.drop.contains(name) {
            Act::Drop
        } else {
            Act::Refuse
        }
    }

    pub fn attribute(&self, name: &str) -> Act {
        if self.attrs.contains(name) {
            Act::Keep
        } else if self.drop_attrs.contains(name) {
            Act::Drop
        } else {
            Act::Refuse
        }
    }

    pub fn holds_text(&self, name: &str) -> bool {
        self.text.contains(name)
    }
}

fn words(list: &'static str) -> BTreeSet<&'static str> {
    list.split_ascii_whitespace().collect()
}

/// The vocabulary of `ns`, if any of its markup may appear in a template.
pub(super) fn of(ns: &str) -> Option<&'static Vocab> {
    static ALL: OnceLock<[Vocab; 8]> = OnceLock::new();
    ALL.get_or_init(|| {
        [
            word(),
            sheet(),
            slide(),
            drawing(),
            picture(),
            word_drawing(),
            word_shape(),
            word_group(),
        ]
    })
    .iter()
    .find(|v| v.ns == ns)
}

fn word() -> Vocab {
    Vocab {
        ns: NS_W,
        keep: words(
            "document body p pPr r rPr t tab br cr sym noBreakHyphen softHyphen ptab drawing \
             ruby rubyPr rt rubyBase rubyAlign hps hpsRaise hpsBaseText lid dir bdo background \
             pStyle keepNext keepLines pageBreakBefore framePr widowControl numPr ilvl numId \
             suppressLineNumbers pBdr top left bottom right between bar start end shd tabs \
             suppressAutoHyphens kinsoku wordWrap overflowPunct topLinePunct autoSpaceDE \
             autoSpaceDN bidi adjustRightInd snapToGrid spacing ind contextualSpacing \
             mirrorIndents suppressOverlap jc textDirection textAlignment textboxTightWrap \
             outlineLvl cnfStyle sectPr \
             rStyle rFonts b bCs i iCs caps smallCaps strike dstrike outline shadow emboss \
             imprint noProof color w kern position sz szCs highlight u effect bdr fitText \
             vertAlign rtl cs em lang eastAsianLayout \
             pgSz pgMar paperSrc pgBorders lnNumType pgNumType cols col formProt vAlign \
             noEndnote titlePg rtlGutter docGrid type \
             tbl tblPr tblStyle tblpPr tblOverlap bidiVisual tblStyleRowBandSize \
             tblStyleColBandSize tblW tblCellSpacing tblInd tblBorders insideH insideV \
             tblLayout tblCellMar tblLook tblGrid gridCol tr trPr tblPrEx trHeight tblHeader \
             cantSplit gridBefore gridAfter wBefore wAfter tc tcPr tcW gridSpan hMerge vMerge \
             tcBorders tl2br tr2bl noWrap tcMar tcFitText hideMark \
             styles docDefaults rPrDefault pPrDefault style name basedOn next link \
             autoRedefine uiPriority semiHidden unhideWhenUsed qFormat locked tblStylePr \
             numbering abstractNum multiLevelType lvl numFmt lvlRestart isLgl suff lvlText \
             lvlJc num abstractNumId lvlOverride startOverride styleLink numStyleLink \
             fonts font panose1 charset family notTrueType pitch sig \
             hdr ftr headerReference footerReference txbxContent",
        ),
        unwrap: words("ins moveTo hyperlink smartTag customXml sdt sdtContent fldSimple"),
        drop: words(
            "del moveFrom moveFromRangeStart moveFromRangeEnd moveToRangeStart moveToRangeEnd \
             customXmlInsRangeStart customXmlInsRangeEnd customXmlDelRangeStart \
             customXmlDelRangeEnd customXmlMoveFromRangeStart customXmlMoveFromRangeEnd \
             customXmlMoveToRangeStart customXmlMoveToRangeEnd \
             rPrChange pPrChange tblPrChange tblPrExChange tblGridChange sectPrChange \
             trPrChange tcPrChange numberingChange cellIns cellDel cellMerge \
             commentRangeStart commentRangeEnd commentReference annotationRef \
             footnoteReference endnoteReference footnoteRef endnoteRef separator \
             continuationSeparator footnotePr endnotePr altName \
             printerSettings bookmarkStart bookmarkEnd permStart permEnd proofErr \
             lastRenderedPageBreak sdtPr sdtEndPr smartTagPr customXmlPr \
             fldChar instrText delInstrText delText \
             vanish webHidden specVanish hidden divId tblCaption tblDescription \
             latentStyles aliases rsid personal personalCompose personalReply \
             nsid tmpl legacy numPicBullet lvlPicBulletId \
             embedRegular embedBold embedItalic embedBoldItalic",
        ),
        attrs: words(
            "val type w h left right top bottom start end header footer gutter space sz color \
             fill themeColor themeTint themeShade themeFill themeFillTint themeFillShade shadow \
             frame ascii hAnsi eastAsia cs hint asciiTheme hAnsiTheme eastAsiaTheme cstheme \
             bidi before after line lineRule beforeAutospacing afterAutospacing beforeLines \
             afterLines firstLine hanging leftChars rightChars startChars endChars \
             firstLineChars hangingChars orient code num equalWidth sep linePitch charSpace \
             offsetFrom display zOrder countBy restart distance fmt chapStyle chapSep \
             hRule vRule hSpace vSpace wrap vAnchor hAnchor x y xAlign yAlign anchorLock lines \
             dropCap leftFromText rightFromText topFromText bottomFromText vertAnchor \
             horzAnchor tblpX tblpXSpec tblpY tblpYSpec firstRow lastRow firstColumn lastColumn \
             noHBand noVBand oddHBand evenHBand oddVBand evenVBand firstRowFirstColumn \
             firstRowLastColumn lastRowFirstColumn lastRowLastColumn pos leader char font clear \
             alignment relativeTo styleId customStyle default name numId abstractNumId ilvl \
             tplc lvl usb0 usb1 usb2 usb3 csb0 csb1 characterSet combine combineBrackets \
             vert vertCompress id first other csTheme",
        ),
        drop_attrs: words(
            "rsidR rsidRPr rsidRDefault rsidP rsidDel rsidSect rsidTr author date initials \
             tentative conformance",
        ),
        text: words("t"),
    }
}

fn sheet() -> Vocab {
    Vocab {
        ns: NS_X,
        keep: words(
            "worksheet sheetPr tabColor outlinePr pageSetUpPr sheetViews sheetView pane \
             selection sheetFormatPr cols col sheetData row c f v is t r rPr rFont mergeCells \
             mergeCell conditionalFormatting cfRule formula colorScale cfvo color dataBar \
             iconSet dataValidations dataValidation formula1 formula2 autoFilter printOptions \
             pageMargins pageSetup rowBreaks colBreaks brk si \
             styleSheet numFmts numFmt fonts font b i strike condense extend outline shadow u \
             vertAlign sz name family charset scheme fills fill patternFill fgColor bgColor \
             gradientFill stop borders border left right top bottom diagonal start end vertical \
             horizontal cellStyleXfs cellXfs xf alignment protection cellStyles cellStyle dxfs \
             dxf tableStyles colors indexedColors rgbColor mruColors tableParts tablePart",
        ),
        unwrap: BTreeSet::new(),
        drop: words(
            "dimension sheetCalcPr sheetProtection protectedRanges scenarios filterColumn \
             sortState dataConsolidate customSheetViews hyperlinks phoneticPr rPh headerFooter \
             customProperties cellWatches ignoredErrors smartTags legacyDrawing legacyDrawingHF \
             drawingHF webPublishItems tableStyle extLst",
        ),
        attrs: words(
            "r s t ref si ca aca bx min max width style customWidth bestFit \
             outlineLevel collapsed spans ht customHeight customFormat thickTop thickBot ph \
             rgb theme tint indexed auto summaryBelow summaryRight applyStyles \
             showOutlineSymbols autoPageBreaks fitToPage windowProtection showFormulas \
             showGridLines showRowColHeaders showZeros rightToLeft tabSelected showRuler \
             defaultGridColor showWhiteSpace view topLeftCell colorId zoomScale \
             zoomScaleNormal zoomScaleSheetLayoutView zoomScalePageLayoutView workbookViewId \
             xSplit ySplit activePane state pane activeCell activeCellId sqref baseColWidth \
             defaultColWidth defaultRowHeight outlineLevelRow outlineLevelCol \
             pivot type dxfId priority stopIfTrue aboveAverage percent bottom operator text \
             timePeriod rank stdDev equalAverage val gte minLength maxLength showValue iconSet \
             reverse errorStyle imeMode allowBlank showDropDown showInputMessage \
             showErrorMessage \
             horizontalCentered verticalCentered headings gridLines gridLinesSet left right top \
             header footer paperSize paperHeight paperWidth scale firstPageNumber fitToWidth \
             fitToHeight pageOrder orientation usePrinterDefaults blackAndWhite draft \
             cellComments useFirstPageNumber errors horizontalDpi verticalDpi copies man pt id \
             manualBreakCount numFmtId formatCode patternType degree position diagonalUp \
             diagonalDown outline fontId fillId borderId xfId quotePrefix pivotButton \
             applyNumberFormat applyFont applyFill applyBorder applyAlignment applyProtection \
             horizontal vertical textRotation wrapText indent relativeIndent justifyLastLine \
             shrinkToFit readingOrder locked name builtinId iLevel customBuiltin \
             defaultTableStyle defaultPivotStyle space mergeCell",
        ),
        drop_attrs: words(
            "hidden zeroHeight count uniqueCount cm vm codeName syncHorizontal syncVertical syncRef \
             transitionEvaluation transitionEntry published filterMode enableFormatConditionsCalculation \
             disablePrompts xWindow yWindow dt2D dtr r1 r2 del1 del2 phonetic \
             errorTitle error promptTitle prompt",
        ),
        text: words("t v f formula formula1 formula2"),
    }
}

fn slide() -> Vocab {
    Vocab {
        ns: NS_P,
        keep: words(
            "presentation sldMasterIdLst sldMasterId sldIdLst sldId sldSz notesSz \
             defaultTextStyle sld sldLayout sldMaster cSld bg bgPr bgRef spTree nvGrpSpPr cNvPr \
             cNvGrpSpPr nvPr ph grpSpPr sp nvSpPr cNvSpPr spPr style txBody grpSp pic nvPicPr \
             cNvPicPr blipFill cxnSp nvCxnSpPr cNvCxnSpPr graphicFrame nvGraphicFramePr \
             cNvGraphicFramePr xfrm clrMapOvr clrMap sldLayoutIdLst sldLayoutId txStyles \
             titleStyle bodyStyle otherStyle",
        ),
        unwrap: BTreeSet::new(),
        drop: words(
            "notesMasterIdLst handoutMasterIdLst smartTags embeddedFontLst custShowLst \
             photoAlbum custDataLst kinsoku modifyVerifier transition timing hf extLst",
        ),
        attrs: words(
            "id firstSlideNum showSpecialPlsOnTitleSld rtl strictFirstAndLastChars cx cy type \
             showMasterSp showMasterPhAnim name bwMode shadeToTitle idx orient sz \
             hasCustomPrompt isPhoto userDrawn useBgFill txBox preserve bg1 tx1 bg2 tx2 accent1 \
             accent2 accent3 accent4 accent5 accent6 hlink folHlink rotWithShape dpi descr",
        ),
        drop_attrs: words(
            "show serverZoom removePersonalInfoOnSave compatMode conformance \
             embedTrueTypeFonts saveSubsetFonts autoCompressPictures bookmarkIdSeed matchingName \
             title hidden macro textlink preferRelativeResize",
        ),
        text: BTreeSet::new(),
    }
}

fn drawing() -> Vocab {
    Vocab {
        ns: NS_A,
        keep: words(
            "graphic graphicData xfrm off ext chOff chExt prstGeom avLst gd custGeom gdLst \
             ahLst ahXY ahPolar pos cxnLst cxn rect pathLst path moveTo lnTo arcTo quadBezTo \
             cubicBezTo close pt noFill solidFill gradFill gsLst gs lin fillToRect tileRect \
             blipFill blip srcRect stretch fillRect tile pattFill fgClr bgClr grpFill \
             alphaBiLevel alphaCeiling alphaFloor alphaInv alphaMod alphaModFix alphaRepl \
             biLevel clrChange clrFrom clrTo clrRepl duotone grayscl lum fillOverlay \
             srgbClr schemeClr sysClr prstClr scrgbClr hslClr tint shade comp inv gray alpha \
             alphaOff hue hueOff hueMod sat satOff satMod lumOff lumMod red redOff redMod green \
             greenOff greenMod blue blueOff blueMod gamma invGamma \
             ln lnRef fillRef effectRef fontRef prstDash custDash ds round bevel miter headEnd \
             tailEnd effectLst blur glow innerShdw outerShdw prstShdw reflection softEdge \
             scene3d camera lightRig rot sp3d bevelT bevelB extrusionClr contourClr \
             bodyPr lstStyle p pPr r rPr t br fld endParaRPr lvl1pPr lvl2pPr lvl3pPr lvl4pPr \
             lvl5pPr lvl6pPr lvl7pPr lvl8pPr lvl9pPr defPPr defRPr lnSpc spcBef spcAft spcPct \
             spcPts buClrTx buClr buSzTx buSzPct buSzPts buFontTx buFont buNone buAutoNum \
             buChar buBlip tabLst tab latin ea cs sym normAutofit spAutoFit noAutofit \
             prstTxWarp flatTx highlight uLnTx uLn uFillTx uFill rtl \
             tbl tblPr tableStyleId tblGrid gridCol tr tc txBody tcPr lnL lnR lnT lnB \
             lnTlToBr lnBlToTr spLocks grpSpLocks picLocks cxnSpLocks graphicFrameLocks stCxn \
             endCxn theme themeElements clrScheme dk1 lt1 dk2 lt2 accent1 accent2 accent3 \
             accent4 accent5 accent6 hlink folHlink fontScheme majorFont minorFont font \
             fmtScheme fillStyleLst lnStyleLst effectStyleLst effectStyle bgFillStyleLst \
             objectDefaults spDef lnDef txDef spPr style extraClrSchemeLst extraClrScheme \
             clrMap overrideClrMapping masterClrMapping",
        ),
        unwrap: BTreeSet::new(),
        drop: words("hlinkClick hlinkMouseOver hlinkHover custClrLst extLst"),
        attrs: words(
            "uri x y cx cy rot flipH flipV prst name fmla path w h fill stroke extrusionOk g xfr1 xfr2 \
             wR hR stAng swAng l t r b ang scaled rotWithShape flip pos tx ty sx sy algn cstate \
             dpi amt thresh val lastClr hue sat lum bright contrast useA blend grow rad dist \
             dir blurRad stA stPos endA endPos fadeDir kx ky cap cmpd len lim d sp fov zoom rig \
             lat lon rev z extrusionH contourW prstMaterial idx \
             lang altLang sz b i u strike kern cap spc normalizeH baseline noProof kumimoji \
             marL marR lvl indent defTabSz rtl eaLnBrk fontAlgn latinLnBrk hangingPunct type \
             startAt char typeface panose pitchFamily charset script \
             spcFirstLastPara vertOverflow horzOverflow vert wrap lIns tIns rIns bIns numCol \
             spcCol rtlCol fromWordArt anchor anchorCtr forceAA upright compatLnSpc fontScale \
             lnSpcReduction firstRow firstCol lastRow lastCol bandRow bandCol gridSpan rowSpan \
             hMerge vMerge marT marB horzOverflow id \
             noGrp noSelect noRot noChangeAspect noMove noResize noEditPoints noAdjustHandles \
             noChangeArrowheads noChangeShapeType noTextEdit noUngrp noCrop noDrilldown \
             bg1 tx1 bg2 tx2 accent1 accent2 accent3 accent4 accent5 accent6 hlink folHlink \
             bwMode minX maxX minY maxY minR maxR minAng maxAng gdRefX gdRefY gdRefR gdRefAng",
        ),
        drop_attrs: words("dirty err smtClean smtId bmk macro textlink"),
        text: words("t tableStyleId"),
    }
}

fn picture() -> Vocab {
    Vocab {
        ns: NS_PIC,
        keep: words("pic nvPicPr cNvPr cNvPicPr blipFill spPr"),
        unwrap: BTreeSet::new(),
        drop: BTreeSet::new(),
        attrs: words("id name bwMode dpi rotWithShape descr"),
        drop_attrs: words("title hidden preferRelativeResize"),
        text: BTreeSet::new(),
    }
}

/// A Word shape: its text box holds Word paragraphs, cleaned like any others.
fn word_shape() -> Vocab {
    Vocab {
        ns: NS_WPS,
        keep: words("wsp cNvPr cNvSpPr cNvCnPr spPr style txbx bodyPr"),
        unwrap: BTreeSet::new(),
        drop: words("extLst"),
        attrs: words(
            "id name descr txBox normalEastAsianFlow bwMode rot spcFirstLastPara vertOverflow \
             horzOverflow vert wrap lIns tIns rIns bIns numCol spcCol rtlCol fromWordArt \
             anchor anchorCtr forceAA upright compatLnSpc",
        ),
        drop_attrs: words("title hidden"),
        text: BTreeSet::new(),
    }
}

/// A group of Word shapes and pictures.
fn word_group() -> Vocab {
    Vocab {
        ns: NS_WPG,
        keep: words("wgp grpSp cNvPr cNvGrpSpPr grpSpPr"),
        unwrap: BTreeSet::new(),
        drop: words("extLst"),
        attrs: words("id name descr"),
        drop_attrs: words("title hidden"),
        text: BTreeSet::new(),
    }
}

fn word_drawing() -> Vocab {
    Vocab {
        ns: NS_WP,
        keep: words(
            "inline anchor simplePos positionH positionV align posOffset extent effectExtent \
             wrapNone wrapSquare wrapTight wrapThrough wrapTopAndBottom wrapPolygon start \
             lineTo docPr cNvGraphicFramePr",
        ),
        unwrap: BTreeSet::new(),
        drop: BTreeSet::new(),
        attrs: words(
            "distT distB distL distR simplePos relativeHeight behindDoc locked layoutInCell \
             allowOverlap x y cx cy l t r b relativeFrom wrapText edited id name descr",
        ),
        drop_attrs: words("title hidden"),
        text: words("align posOffset"),
    }
}
