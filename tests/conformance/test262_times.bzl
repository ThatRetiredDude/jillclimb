"""Sparse Test262 execution times in milliseconds, keyed by zero-based variant ordinal.

Linux x86-64, opt, jillclimb 40eff11, Test262 b0f0d09. Keep only observations
of at least 500 ms. Initial sample: first 1,752 requests on each of shards 0
and 1 of 16 (send to reply, one worker), plus a 287-case Bazel worker run.
These are hints, never inputs to scoring. Refresh from a fresh --noslim_profile
trace using "waiting for response from worker" inside each Test262Case action,
not action duration (which includes waiting for admission).
"""

TIMED_INVENTORY = "8fa2c42469ecaf58"

SLOW_MS = {
    74: 6000,  # annexB/built-ins/RegExp/RegExp-leading-escape-BMP.js:sloppy
    75: 6284,  # annexB/built-ins/RegExp/RegExp-leading-escape-BMP.js:strict
    78: 6066,  # annexB/built-ins/RegExp/RegExp-trailing-escape-BMP.js:sloppy
    79: 5888,  # annexB/built-ins/RegExp/RegExp-trailing-escape-BMP.js:strict
    8784: 1121,  # built-ins/Atomics/notify/notify-two.js:sloppy
    8785: 1116,  # built-ins/Atomics/notify/notify-two.js:strict
    9104: 1109,  # built-ins/Atomics/waitAsync/bigint/no-spurious-wakeup-on-exchange.js:sloppy
    9105: 1107,  # built-ins/Atomics/waitAsync/bigint/no-spurious-wakeup-on-exchange.js:strict
    9184: 1108,  # built-ins/Atomics/waitAsync/nan-for-timeout-agent.js:sloppy
    9200: 1124,  # built-ins/Atomics/waitAsync/no-spurious-wakeup-on-exchange.js:sloppy
    9201: 1114,  # built-ins/Atomics/waitAsync/no-spurious-wakeup-on-exchange.js:strict
    26288: 25977,  # built-ins/RegExp/CharacterClassEscapes/character-class-digit-class-escape-negative-cases.js:sloppy
    26289: 25604,  # built-ins/RegExp/CharacterClassEscapes/character-class-digit-class-escape-negative-cases.js:strict
    26304: 17565,  # built-ins/RegExp/CharacterClassEscapes/character-class-whitespace-class-escape-negative-cases.js:sloppy
    26305: 16010,  # built-ins/RegExp/CharacterClassEscapes/character-class-whitespace-class-escape-negative-cases.js:strict
    27360: 14640,  # built-ins/RegExp/property-escapes/generated/Alphabetic.js:sloppy
    27361: 14073,  # built-ins/RegExp/property-escapes/generated/Alphabetic.js:strict
    27376: 15824,  # built-ins/RegExp/property-escapes/generated/Changes_When_Casemapped.js:sloppy
    27377: 15256,  # built-ins/RegExp/property-escapes/generated/Changes_When_Casemapped.js:strict
    27392: 15818,  # built-ins/RegExp/property-escapes/generated/Diacritic.js:sloppy
    27393: 16522,  # built-ins/RegExp/property-escapes/generated/Diacritic.js:strict
    27408: 14943,  # built-ins/RegExp/property-escapes/generated/General_Category_-_Cased_Letter.js:sloppy
    27409: 14042,  # built-ins/RegExp/property-escapes/generated/General_Category_-_Cased_Letter.js:strict
    27424: 15103,  # built-ins/RegExp/property-escapes/generated/General_Category_-_Final_Punctuation.js:sloppy
    27425: 15339,  # built-ins/RegExp/property-escapes/generated/General_Category_-_Final_Punctuation.js:strict
    27440: 16247,  # built-ins/RegExp/property-escapes/generated/General_Category_-_Math_Symbol.js:sloppy
    27441: 16319,  # built-ins/RegExp/property-escapes/generated/General_Category_-_Math_Symbol.js:strict
    27456: 17311,  # built-ins/RegExp/property-escapes/generated/General_Category_-_Other_Number.js:sloppy
    27457: 17707,  # built-ins/RegExp/property-escapes/generated/General_Category_-_Other_Number.js:strict
    27472: 21159,  # built-ins/RegExp/property-escapes/generated/General_Category_-_Spacing_Mark.js:sloppy
    27473: 21024,  # built-ins/RegExp/property-escapes/generated/General_Category_-_Spacing_Mark.js:strict
    27488: 16112,  # built-ins/RegExp/property-escapes/generated/Hex_Digit.js:sloppy
    27489: 16290,  # built-ins/RegExp/property-escapes/generated/Hex_Digit.js:strict
    27504: 16724,  # built-ins/RegExp/property-escapes/generated/Lowercase.js:sloppy
    27505: 16763,  # built-ins/RegExp/property-escapes/generated/Lowercase.js:strict
    27520: 13777,  # built-ins/RegExp/property-escapes/generated/Script_-_Adlam.js:sloppy
    27521: 14174,  # built-ins/RegExp/property-escapes/generated/Script_-_Adlam.js:strict
    27536: 14592,  # built-ins/RegExp/property-escapes/generated/Script_-_Bassa_Vah.js:sloppy
    27537: 14871,  # built-ins/RegExp/property-escapes/generated/Script_-_Bassa_Vah.js:strict
    27552: 13773,  # built-ins/RegExp/property-escapes/generated/Script_-_Buginese.js:sloppy
    27553: 13988,  # built-ins/RegExp/property-escapes/generated/Script_-_Buginese.js:strict
    27568: 15794,  # built-ins/RegExp/property-escapes/generated/Script_-_Chorasmian.js:sloppy
    27569: 15932,  # built-ins/RegExp/property-escapes/generated/Script_-_Chorasmian.js:strict
    27584: 16249,  # built-ins/RegExp/property-escapes/generated/Script_-_Devanagari.js:sloppy
    27585: 16416,  # built-ins/RegExp/property-escapes/generated/Script_-_Devanagari.js:strict
    27600: 15362,  # built-ins/RegExp/property-escapes/generated/Script_-_Garay.js:sloppy
    27601: 15149,  # built-ins/RegExp/property-escapes/generated/Script_-_Garay.js:strict
    27616: 15413,  # built-ins/RegExp/property-escapes/generated/Script_-_Gurmukhi.js:sloppy
    27617: 15115,  # built-ins/RegExp/property-escapes/generated/Script_-_Gurmukhi.js:strict
    27632: 15727,  # built-ins/RegExp/property-escapes/generated/Script_-_Hiragana.js:sloppy
    27633: 15961,  # built-ins/RegExp/property-escapes/generated/Script_-_Hiragana.js:strict
    27648: 13300,  # built-ins/RegExp/property-escapes/generated/Script_-_Katakana.js:sloppy
    27649: 13485,  # built-ins/RegExp/property-escapes/generated/Script_-_Katakana.js:strict
    27664: 15091,  # built-ins/RegExp/property-escapes/generated/Script_-_Kirat_Rai.js:sloppy
    27665: 14398,  # built-ins/RegExp/property-escapes/generated/Script_-_Kirat_Rai.js:strict
    27680: 14444,  # built-ins/RegExp/property-escapes/generated/Script_-_Lycian.js:sloppy
    27681: 14286,  # built-ins/RegExp/property-escapes/generated/Script_-_Lycian.js:strict
    27696: 14486,  # built-ins/RegExp/property-escapes/generated/Script_-_Masaram_Gondi.js:sloppy
    27697: 14564,  # built-ins/RegExp/property-escapes/generated/Script_-_Masaram_Gondi.js:strict
    27712: 13718,  # built-ins/RegExp/property-escapes/generated/Script_-_Mongolian.js:sloppy
    27713: 13586,  # built-ins/RegExp/property-escapes/generated/Script_-_Mongolian.js:strict
    27728: 13884,  # built-ins/RegExp/property-escapes/generated/Script_-_Newa.js:sloppy
    27729: 13512,  # built-ins/RegExp/property-escapes/generated/Script_-_Newa.js:strict
    27744: 14067,  # built-ins/RegExp/property-escapes/generated/Script_-_Old_Italic.js:sloppy
    27745: 13522,  # built-ins/RegExp/property-escapes/generated/Script_-_Old_Italic.js:strict
    27760: 20301,  # built-ins/RegExp/property-escapes/generated/Script_-_Oriya.js:sloppy
    27761: 18111,  # built-ins/RegExp/property-escapes/generated/Script_-_Oriya.js:strict
    27776: 17165,  # built-ins/RegExp/property-escapes/generated/Script_-_Psalter_Pahlavi.js:sloppy
    27777: 19049,  # built-ins/RegExp/property-escapes/generated/Script_-_Psalter_Pahlavi.js:strict
    27792: 14355,  # built-ins/RegExp/property-escapes/generated/Script_-_Sidetic.js:sloppy
    27793: 14282,  # built-ins/RegExp/property-escapes/generated/Script_-_Sidetic.js:strict
    27808: 21252,  # built-ins/RegExp/property-escapes/generated/Script_-_Syloti_Nagri.js:sloppy
    27809: 16821,  # built-ins/RegExp/property-escapes/generated/Script_-_Syloti_Nagri.js:strict
    27824: 16942,  # built-ins/RegExp/property-escapes/generated/Script_-_Takri.js:sloppy
    27825: 18794,  # built-ins/RegExp/property-escapes/generated/Script_-_Takri.js:strict
    27840: 16327,  # built-ins/RegExp/property-escapes/generated/Script_-_Tifinagh.js:sloppy
    27841: 15925,  # built-ins/RegExp/property-escapes/generated/Script_-_Tifinagh.js:strict
    27856: 15715,  # built-ins/RegExp/property-escapes/generated/Script_-_Vai.js:sloppy
    27857: 15511,  # built-ins/RegExp/property-escapes/generated/Script_-_Vai.js:strict
    27872: 15115,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Ahom.js:sloppy
    27873: 14262,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Ahom.js:strict
    27888: 19273,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Batak.js:sloppy
    27889: 20076,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Batak.js:strict
    27904: 13603,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Buhid.js:sloppy
    27905: 14042,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Buhid.js:strict
    27920: 14331,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Common.js:sloppy
    27921: 14336,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Common.js:strict
    27936: 13516,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Dives_Akuru.js:sloppy
    27937: 13725,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Dives_Akuru.js:strict
    27952: 12652,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Georgian.js:sloppy
    27953: 12811,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Georgian.js:strict
    27968: 15031,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Gurung_Khema.js:sloppy
    27969: 12746,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Gurung_Khema.js:strict
    27984: 17454,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Imperial_Aramaic.js:sloppy
    27985: 17099,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Imperial_Aramaic.js:strict
    28000: 17595,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Kawi.js:sloppy
    28001: 17678,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Kawi.js:strict
    28016: 18026,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Lao.js:sloppy
    28017: 17325,  # built-ins/RegExp/property-escapes/generated/Script_Extensions_-_Lao.js:strict
}
