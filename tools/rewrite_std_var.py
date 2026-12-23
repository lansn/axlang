#!/usr/bin/env python3
# 批量将 ax 标准库文件中的 `var name= expr` / `var name: type = expr` 替换为
# 显式类型声明 `type name= expr`。模块级 `var`（flag.ax 的 flagStore 等）保留不变。

import re
import os

STD = r"D:/Project/axlang/axc/std"

# 文件 -> [(old_var_decl, new_typed_decl), ...]
# old_var_decl 包含 "var name=" 形式，new_typed_decl 是 "type name=" 形式
REPLACEMENTS = {}

# ---------------- base64.ax ----------------
REPLACEMENTS["base64.ax"] = [
    ('var result= ""', 'string result= ""'),
    ('var buffer= 0', 'int buffer= 0'),
    ('var bitsInBuffer= 0', 'int bitsInBuffer= 0'),
    ('var index= (buffer >> bitsInBuffer) & 63', 'int index= (buffer >> bitsInBuffer) & 63'),
    ('var ch= base64Chars.at(index) ?? ""', 'string ch= base64Chars.at(index) ?? ""'),
    ('var padding= (4 - (result.len() % 4)) % 4', 'int padding= (4 - (result.len() % 4)) % 4'),
    ('var result: int[] = [0]', 'int[] result = [0]'),
    ('var cp= input.codepointAt(paddedLen - 1) ?? 0', 'int cp= input.codepointAt(paddedLen - 1) ?? 0'),
    ('var paddedLen= input.len()', 'int paddedLen= input.len()'),
    ('var cp= input.codepointAt(i) ?? 0', 'int cp= input.codepointAt(i) ?? 0'),
    ('var index= base64IndexOfByCp(cp)', 'int index= base64IndexOfByCp(cp)'),
    ('var byteVal= (buffer >> bitsInBuffer) & 0xFF', 'int byteVal= (buffer >> bitsInBuffer) & 0xFF'),
]

# ---------------- csv.ax ----------------
REPLACEMENTS["csv.ax"] = [
    ('var content= std.file.readAll(r)', 'string content= std.file.readAll(r)'),
    ('var lines= content.split("\\n")', 'string[] lines= content.split("\\n")'),
    ('var n= lines.len()', 'int n= lines.len()'),
    ('var records: string[][] = [[""]]', 'string[][] records = [[""]]'),
]

# ---------------- flag.ax ----------------
# 模块级 var (AX_FLAG_BOOL, AX_FLAG_INT, AX_FLAG_STRING, AX_FLAG_MAX, flagN, posN, flagStore) 保留
# 局部 var 改为显式类型
REPLACEMENTS["flag.ax"] = [
    # findFlagIdx
    ('    var i= 0\n    for i < flagN * 5 {', '    int i= 0\n    for i < flagN * 5 {'),
    # parse
    ('    var args= std.os.args()\n    var i= 0\n    var n= args.len()', '    string[] args= std.os.args()\n    int i= 0\n    int n= args.len()'),
    ('        var arg= args[i]', '        string arg= args[i]'),
    ('        var found= 0', '        int found= 0'),
    ('        var j= 0', '        int j= 0'),
    ('        var base= j * 5', '        int base= j * 5'),
    ('        var flagName= flagStore[base]', '        string flagName= flagStore[base]'),
    ('        var kind= flagStore[base + 1]', '        string kind= flagStore[base + 1]'),
    ('        var dashName= "-" + flagName', '        string dashName= "-" + flagName'),
    ('        var value= args[i + 1]', '        string value= args[i + 1]'),
    ('        var dashEqName= "-" + flagName + "="', '        string dashEqName= "-" + flagName + "="'),
    ('        var eqParts= arg.split("=")', '        string[] eqParts= arg.split("=")'),
    ('        var value= eqParts[1]', '        string value= eqParts[1]'),
    ('        var base2= j * 5', '        int base2= j * 5'),
    # getBool
    ('    var idx= findFlagIdx(name)', '    int idx= findFlagIdx(name)'),
    # getInt
    ('int getInt(string name) {\n    var idx= findFlagIdx(name)', 'int getInt(string name) {\n    int idx= findFlagIdx(name)'),
    # getString
    ('string getString(string name) {\n    var idx= findFlagIdx(name)', 'string getString(string name) {\n    int idx= findFlagIdx(name)'),
    # nFlag
    ('    var count= 0\n    var i= 0\n    for i < flagN {', '    int count= 0\n    int i= 0\n    for i < flagN {'),
    ('        var base= i * 5', '        int base= i * 5'),
    # args()
    ('    var result: string[] = [""]', '    string[] result = [""]'),
    ('    var i= 0\n    for i < posN {', '    int i= 0\n    for i < posN {'),
]

# ---------------- filepath.ax ----------------
REPLACEMENTS["filepath.ax"] = [
    ('var result= ""\n    for i in 0..parts.len() {\n        var part= parts[i]', 'var result= ""\n    for i in 0..parts.len() {\n        string part= parts[i]'),
    ('string[] parts= path.split("/")\n    var n= parts.len()', 'string[] parts= path.split("/")\n    int n= parts.len()'),
    ('var result= ""\n    for i in (0..n - 1) {', 'string result= ""\n    for i in (0..n - 1) {'),
    ('string[] parts= path.split("/")\n    var n= parts.len()\n    if n <= 1 {\n        free(parts)\n        return path\n    }\n    var r= parts[n - 1]', 'string[] parts= path.split("/")\n    int n= parts.len()\n    if n <= 1 {\n        free(parts)\n        return path\n    }\n    string r= parts[n - 1]'),
    ('var b= base(path)\n    var dotIdx= std.string.lastIndexOf(b, ".")', 'string b= base(path)\n    int dotIdx= std.string.lastIndexOf(b, ".")'),
    ('var dotParts= b.split(".")\n    var m= dotParts.len()', 'string[] dotParts= b.split(".")\n    int m= dotParts.len()'),
    ('string[] result = [""]\n    result.resize(0)\n    var idx= std.string.lastIndexOf(path, "/")', 'string[] result = [""]\n    result.resize(0)\n    int idx= std.string.lastIndexOf(path, "/")'),
    ('string[] parts= path.split("/")\n    var n= parts.len()\n    var dirPart= ""', 'string[] parts= path.split("/")\n    int n= parts.len()\n    string dirPart= ""'),
    ('var basePart= parts[n - 1]', 'string basePart= parts[n - 1]'),
    ('string[] parts= path.split("/")\n    var n= parts.len()\n    var result: string[] = [""]', 'string[] parts= path.split("/")\n    int n= parts.len()\n    string[] result = [""]'),
    ('for var i= 0; i < n; {\n        var p= parts[i]', 'for int i= 0; i < n; {\n        string p= parts[i]'),
    ('            var newResult: string[] = [""]', '            string[] newResult = [""]'),
    ('    var joined= ""\n    for j in 0..result.len() {', '    string joined= ""\n    for j in 0..result.len() {'),
]

# ---------------- future.ax ----------------
REPLACEMENTS["future.ax"] = [
    ('var out = 0', 'int out = 0'),
]

# ---------------- iter.ax ----------------
REPLACEMENTS["iter.ax"] = [
    ('var i= 0\n    for true {\n        var v= f(i)', 'int i= 0\n    for true {\n        int v= f(i)'),
    ('var result: int[] = [0]\n    var n= end - start', 'int[] result = [0]\n    int n= end - start'),
    ('var result: int[] = [0]\n    result.resize(0)\n    var n= it.len()', 'int[] result = [0]\n    result.resize(0)\n    int n= it.len()'),
    ('var result: int[] = [0]\n    result.resize(0)\n    var n= it.len()\n    for i in 0..n {\n        var v= it[i]', 'int[] result = [0]\n    result.resize(0)\n    int n= it.len()\n    for i in 0..n {\n        int v= it[i]'),
]

# ---------------- math/big.ax ----------------
REPLACEMENTS["math/big.ax"] = [
    ('var result= ""\n        for i in 1..s.len() {', 'string result= ""\n        for i in 1..s.len() {'),
    ('var i= 0\n    // 顶层算子是', 'int i= 0\n    // 顶层算子是'),
    ('var result= ""\n    // for i < s.len()', 'string result= ""\n    // for i < s.len()'),
    ('var ca= a.at(i) ?? "0"\n        var cb= b.at(i) ?? "0"', 'string ca= a.at(i) ?? "0"\n        string cb= b.at(i) ?? "0"'),
    ('var tmp= a\n        a = b\n        b = tmp\n    var result= ""\n    var carry= 0\n    var i= a.len() - 1\n    var j= b.len() - 1', 'string tmp= a\n        a = b\n        b = tmp\n    string result= ""\n    int carry= 0\n    int i= a.len() - 1\n    int j= b.len() - 1'),
    ('var da= strconv.parseInt(a.at(i) ?? "0", 10)\n        var db= 0', 'int da= strconv.parseInt(a.at(i) ?? "0", 10)\n        int db= 0'),
    ('var sum= da + db + carry', 'int sum= da + db + carry'),
    ('var result= ""\n    var borrow= 0\n    var i= a.len() - 1\n    var j= b.len() - 1', 'string result= ""\n    int borrow= 0\n    int i= a.len() - 1\n    int j= b.len() - 1'),
    ('var da= strconv.parseInt(a.at(i) ?? "0", 10)\n        var db= 0', 'int da= strconv.parseInt(a.at(i) ?? "0", 10)\n        int db= 0'),
    ('var diff= da - db - borrow', 'int diff= da - db - borrow'),
    ('var n= a.len() + b.len()\n    var result: int[] = [0]', 'int n= a.len() + b.len()\n    int[] result = [0]'),
    ('var i= a.len() - 1\n    for i >= 0 {\n        var da= strconv.parseInt(a.at(i) ?? "0", 10)\n        var carry= 0\n        var j= b.len() - 1\n        var pos= i + b.len()\n        for j >= 0 {\n            var db= strconv.parseInt(b.at(j) ?? "0", 10)\n            var prod= da * db + carry + result[pos]', 'int i= a.len() - 1\n    for i >= 0 {\n        int da= strconv.parseInt(a.at(i) ?? "0", 10)\n        int carry= 0\n        int j= b.len() - 1\n        int pos= i + b.len()\n        for j >= 0 {\n            int db= strconv.parseInt(b.at(j) ?? "0", 10)\n            int prod= da * db + carry + result[pos]'),
    ('var s= carry + result[pos]', 'int s= carry + result[pos]'),
    ('var resultStr= ""\n    var idx= 0', 'string resultStr= ""\n    int idx= 0'),
    ('var aLen= a.len()\n    var bLen= b.len()\n    var cmp= 0', 'int aLen= a.len()\n    int bLen= b.len()\n    int cmp= 0'),
    ('var ca= a.at(j) ?? "0"\n            var cb= b.at(j) ?? "0"', 'string ca= a.at(j) ?? "0"\n            string cb= b.at(j) ?? "0"'),
    ('var result= ""\n    var remainder= ""\n    var i= 0', 'string result= ""\n    string remainder= ""\n    int i= 0'),
    ('var nz= 0', 'int nz= 0'),
    ('var count= 0', 'int count= 0'),
    ('var rLen= remainder.len()\n            var subCmp= 0', 'int rLen= remainder.len()\n            int subCmp= 0'),
    ('var cr= remainder.at(j2) ?? "0"\n                    var cb= b.at(j2) ?? "0"', 'string cr= remainder.at(j2) ?? "0"\n                    string cb= b.at(j2) ?? "0"'),
    ('var diff= ""\n            var borrow= 0\n            var pi= rLen - 1\n            var pj= bLen - 1\n            for pi >= 0 {\n                var da= strconv.parseInt(remainder.at(pi) ?? "0", 10)\n                var db= 0', 'string diff= ""\n            int borrow= 0\n            int pi= rLen - 1\n            int pj= bLen - 1\n            for pi >= 0 {\n                int da= strconv.parseInt(remainder.at(pi) ?? "0", 10)\n                int db= 0'),
    ('var d= da - db - borrow', 'int d= da - db - borrow'),
    ('var nz2= 0', 'int nz2= 0'),
    ('var aCopy= a + ""\n    var bCopy= b + ""\n    var aNeg= signOf(aCopy)\n    var bNeg= signOf(bCopy)\n    var aAbs= stripSign(a)\n    var bAbs= stripSign(b)', 'string aCopy= a + ""\n    string bCopy= b + ""\n    int aNeg= signOf(aCopy)\n    int bNeg= signOf(bCopy)\n    string aAbs= stripSign(a)\n    string bAbs= stripSign(b)'),
    ('var c= cmpAbs(bAbs, aAbs)', 'int c= cmpAbs(bAbs, aAbs)'),
    ('var c= cmpAbs(aAbs, bAbs)', 'int c= cmpAbs(aAbs, bAbs)'),
    ('var aCopy= a + ""\n    var bCopy= b + ""\n    var aNeg= signOf(aCopy)\n    var bNeg= signOf(bCopy)\n    var aAbs= stripSign(a)\n    var bAbs= stripSign(b)\n    var prod= mulAbs(aAbs, bAbs)', 'string aCopy= a + ""\n    string bCopy= b + ""\n    int aNeg= signOf(aCopy)\n    int bNeg= signOf(bCopy)\n    string aAbs= stripSign(a)\n    string bAbs= stripSign(b)\n    string prod= mulAbs(aAbs, bAbs)'),
    ('var aCopy= a + ""\n    var bCopy= b + ""\n    var aNeg= signOf(aCopy)\n    var bNeg= signOf(bCopy)\n    var aAbs= stripSign(a)\n    var bAbs= stripSign(b)\n    var quot= divAbs(aAbs + "", bAbs + "")', 'string aCopy= a + ""\n    string bCopy= b + ""\n    int aNeg= signOf(aCopy)\n    int bNeg= signOf(bCopy)\n    string aAbs= stripSign(a)\n    string bAbs= stripSign(b)\n    string quot= divAbs(aAbs + "", bAbs + "")'),
    ('var aCopy= a + ""\n    var aNeg= signOf(aCopy)\n    var aAbs= stripSign(a)\n    var bAbs= stripSign(b)\n    var rem= modAbs(aAbs + "", bAbs + "")', 'string aCopy= a + ""\n    int aNeg= signOf(aCopy)\n    string aAbs= stripSign(a)\n    string bAbs= stripSign(b)\n    string rem= modAbs(aAbs + "", bAbs + "")'),
    ('var aLen= a.len()\n    var bLen= b.len()\n    var cmp= 0', 'int aLen= a.len()\n    int bLen= b.len()\n    int cmp= 0'),
    ('var ca= a.at(j) ?? "0"\n            var cb= b.at(j) ?? "0"', 'string ca= a.at(j) ?? "0"\n            string cb= b.at(j) ?? "0"'),
    ('var remainder= ""\n    var i= 0', 'string remainder= ""\n    int i= 0'),
    ('var nz= 0', 'int nz= 0'),
    ('var rLen= remainder.len()\n                var subCmp= 0', 'int rLen= remainder.len()\n                int subCmp= 0'),
    ('var cr= remainder.at(j2) ?? "0"\n                    var cb= b.at(j2) ?? "0"', 'string cr= remainder.at(j2) ?? "0"\n                    string cb= b.at(j2) ?? "0"'),
    ('var diff= ""\n            var borrow= 0\n            var pi= rLen - 1\n            var pj= bLen - 1\n            for pi >= 0 {\n                var da= strconv.parseInt(remainder.at(pi) ?? "0", 10)\n                var db= 0', 'string diff= ""\n            int borrow= 0\n            int pi= rLen - 1\n            int pj= bLen - 1\n            for pi >= 0 {\n                int da= strconv.parseInt(remainder.at(pi) ?? "0", 10)\n                int db= 0'),
    ('var d= da - db - borrow', 'int d= da - db - borrow'),
    ('var nz2= 0', 'int nz2= 0'),
    ('var aAbs= stripSign(a)\n    var bAbs= stripSign(b)', 'string aAbs= stripSign(a)\n    string bAbs= stripSign(b)'),
    ('var rem= mod(aAbs, bAbs)', 'string rem= mod(aAbs, bAbs)'),
]

# ---------------- net/http.ax ----------------
REPLACEMENTS["net/http.ax"] = [
    ('var result= ["http", "", "80", "/", ""]', 'string[] result = ["http", "", "80", "/", ""]'),
    ('var schemeParts= url.split("://")', 'string[] schemeParts= url.split("://")'),
    ('var scheme= "http"\n    var rest= url', 'string scheme= "http"\n    string rest= url'),
    ('var defaultPort= 80', 'int defaultPort= 80'),
    ('var restParts= rest.split("/")\n    var hostPort= restParts[0]', 'string[] restParts= rest.split("/")\n    string hostPort= restParts[0]'),
    ('var path= ""\n    var n= restParts.len()', 'string path= ""\n    int n= restParts.len()'),
    ('var query= ""\n    var pathQuery= path.split("?")', 'string query= ""\n    string[] pathQuery= path.split("?")'),
    ('var host= ""\n    var portStr= strconv.itoa(defaultPort)', 'string host= ""\n    string portStr= strconv.itoa(defaultPort)'),
    ('var bracketParts= hostPort.split("]:")', 'string[] bracketParts= hostPort.split("]:")'),
    ('var hostParts= hostPort.split(":")', 'string[] hostParts= hostPort.split(":")'),
    ('var lines= headerText.split("\\r\\n")\n    for i in 0..lines.len() {\n        var line= lines[i]\n        var kv= line.split(": ")\n        if kv.len() > 1 {\n            var hname= kv[0]', 'string[] lines= headerText.split("\\r\\n")\n    for i in 0..lines.len() {\n        string line= lines[i]\n        string[] kv= line.split(": ")\n        if kv.len() > 1 {\n            string hname= kv[0]'),
    ('var val= ""\n                for j in 1..kv.len() {', 'string val= ""\n                for j in 1..kv.len() {'),
    ('var fd= -1\n    if useTls != 0 {\n        var ctx= tls.ctxNew(1)', 'int fd= -1\n    if useTls != 0 {\n        int ctx= tls.ctxNew(1)'),
    # doRequestOnce locals
    ('var scheme= ""\n    var host= ""\n    var port= 0\n    var path= "/"\n    var query= ""\n    var useTls= 0\n    var poolKey= ""\n    var fd= -1\n    var request= ""\n    var sendOk= 0\n    var attempt= 0\n    var headBuf= ""\n    var chunk= ""\n    var headerPart= ""\n    var bodyStart= ""\n    var statusLine= ""\n    var statusCodeStr= "0"\n    var statusCode= 0\n    var respHeaders= ""\n    var clStr= ""\n    var contentLength= 0\n    var te= ""\n    var isChunked= 0\n    var respBody= ""\n    var want= 0\n    var chunkSize= 0',
     'string scheme= ""\n    string host= ""\n    int port= 0\n    string path= "/"\n    string query= ""\n    int useTls= 0\n    string poolKey= ""\n    int fd= -1\n    string request= ""\n    int sendOk= 0\n    int attempt= 0\n    string headBuf= ""\n    string chunk= ""\n    string headerPart= ""\n    string bodyStart= ""\n    string statusLine= ""\n    string statusCodeStr= "0"\n    int statusCode= 0\n    string respHeaders= ""\n    string clStr= ""\n    int contentLength= 0\n    string te= ""\n    int isChunked= 0\n    string respBody= ""\n    int want= 0\n    int chunkSize= 0'),
    ('var urlInfo= parseUrl(url)', 'string[] urlInfo= parseUrl(url)'),
    ('var err= ["-1", "", ""]', 'string[] err= ["-1", "", ""]'),
    ('var hdrs1= parseHeaders(headerPart)', 'string[] hdrs1= parseHeaders(headerPart)'),
    ('var hdrs2= parseHeaders(headerPart)', 'string[] hdrs2= parseHeaders(headerPart)'),
    ('var statusParts= statusLine.split(" ")', 'string[] statusParts= statusLine.split(" ")'),
    ('var headParts= headBuf.split("\\r\\n\\r\\n")', 'string[] headParts= headBuf.split("\\r\\n\\r\\n")'),
    ('var headerLines= headerPart.split("\\r\\n")', 'string[] headerLines= headerPart.split("\\r\\n")'),
    # doRequestRaw
    ('var redirectCount= 0\n    var curMethod= method\n    var curUrl= url\n    var curHeaders= headers\n    var curContentType= contentType\n    var curBody= body',
     'int redirectCount= 0\n    string curMethod= method\n    string curUrl= url\n    string[] curHeaders= headers\n    string curContentType= contentType\n    string curBody= body'),
    ('var result= doRequestOnce(curMethod, curUrl, curHeaders, curContentType, curBody, timeout_ms, keepAlive)\n        var statusCodeStr= result[0]\n        var respBody= result[1]\n        var respHeaders= result[2]',
     'string[] result= doRequestOnce(curMethod, curUrl, curHeaders, curContentType, curBody, timeout_ms, keepAlive)\n        string statusCodeStr= result[0]\n        string respBody= result[1]\n        string respHeaders= result[2]'),
    ('var statusCode= strconv.parseInt(statusCodeStr, 10)', 'int statusCode= strconv.parseInt(statusCodeStr, 10)'),
    ('var location= findHeader(respHeaders, "Location")', 'string location= findHeader(respHeaders, "Location")'),
    ('var finalResult= [statusCodeStr, respBody, respHeaders]', 'string[] finalResult= [statusCodeStr, respBody, respHeaders]'),
]

# ---------------- net/url.ax ----------------
REPLACEMENTS["net/url.ax"] = [
    ('var unreserved= "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.~"\n    for i in 0..unreserved.len() {\n        var c= unreserved.at(i) ?? ""', 'string unreserved= "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.~"\n    for i in 0..unreserved.len() {\n        string c= unreserved.at(i) ?? ""'),
    ('var code= int(ch.codepointAt(0) ?? 0)\n    var hex= "0123456789ABCDEF"\n    var hi= hex.at(code / 16) ?? "0"\n    var lo= hex.at(code % 16) ?? "0"', 'int code= int(ch.codepointAt(0) ?? 0)\n    string hex= "0123456789ABCDEF"\n    string hi= hex.at(code / 16) ?? "0"\n    string lo= hex.at(code % 16) ?? "0"'),
    ('var schemeParts= url.split("://")\n    var rest= schemeParts[1]\n    free(schemeParts)\n\n    var pathParts= rest.split("/")\n    var hostPort= pathParts[0]\n\n    var path= ""\n    var n= pathParts.len()\n    for i in 1..n {\n        path = path + "/"\n        path = path + pathParts[i]\n    }\n    if path == "" {\n        path = "/"\n    }\n    free(pathParts)\n\n    var hostParts= hostPort.split(":")\n    var host= hostParts[0]\n    var portStr= "80"', 'string[] schemeParts= url.split("://")\n    string rest= schemeParts[1]\n    free(schemeParts)\n\n    string[] pathParts= rest.split("/")\n    string hostPort= pathParts[0]\n\n    string path= ""\n    int n= pathParts.len()\n    for i in 1..n {\n        path = path + "/"\n        path = path + pathParts[i]\n    }\n    if path == "" {\n        path = "/"\n    }\n    free(pathParts)\n\n    string[] hostParts= hostPort.split(":")\n    string host= hostParts[0]\n    string portStr= "80"'),
    ('var result= [host, portStr, path]', 'string[] result = [host, portStr, path]'),
    ('var result= ""\n    for i in 0..s.len() {\n        var ch= s.at(i) ?? ""', 'string result= ""\n    for i in 0..s.len() {\n        string ch= s.at(i) ?? ""'),
]

# ---------------- path.ax ----------------
REPLACEMENTS["path.ax"] = [
    ('var result= ""\n    for i in 0..parts.len() {\n        var part= parts[i]', 'string result= ""\n    for i in 0..parts.len() {\n        string part= parts[i]'),
    ('var parts= path.split("/")\n    var n= parts.len()', 'string[] parts= path.split("/")\n    int n= parts.len()'),
    ('var result= ""\n    for i in (0..n - 1) {', 'string result= ""\n    for i in (0..n - 1) {'),
    ('var parts= path.split("/")\n    var n= parts.len()\n    if n <= 1 {\n        free(parts)\n        return path\n    }\n    var r= parts[n - 1]', 'string[] parts= path.split("/")\n    int n= parts.len()\n    if n <= 1 {\n        free(parts)\n        return path\n    }\n    string r= parts[n - 1]'),
    ('var b= base(path)\n    var dotIdx= std.string.lastIndexOf(b, ".")', 'string b= base(path)\n    int dotIdx= std.string.lastIndexOf(b, ".")'),
    ('var dotParts= b.split(".")\n    var m= dotParts.len()\n    if m <= 1 {\n        return ""\n    }\n    var r= "." + dotParts[m - 1]', 'string[] dotParts= b.split(".")\n    int m= dotParts.len()\n    if m <= 1 {\n        return ""\n    }\n    string r= "." + dotParts[m - 1]'),
    ('var parts= path.split("/")\n    var n= parts.len()\n    var result: string[] = [""]', 'string[] parts= path.split("/")\n    int n= parts.len()\n    string[] result = [""]'),
    ('for var i= 0; i < n; {\n        var p= parts[i]', 'for int i= 0; i < n; {\n        string p= parts[i]'),
    ('var newResult: string[] = [""]', 'string[] newResult = [""]'),
    ('var joined= ""\n    for j in 0..result.len() {', 'string joined= ""\n    for j in 0..result.len() {'),
]

# ---------------- encoding/base32.ax ----------------
REPLACEMENTS["encoding/base32.ax"] = [
    ('var result= ""\n    var buffer= 0\n    var bitsInBuffer= 0\n    for i in 0..input.len() {\n        buffer = (buffer << 8) | (input[i] & 0xFF)\n        bitsInBuffer = bitsInBuffer + 8\n        for bitsInBuffer >= 5 {\n            bitsInBuffer = bitsInBuffer - 5\n            var index= (buffer >> bitsInBuffer) & 31\n            buffer = buffer & ((1 << bitsInBuffer) - 1)\n            result = result + (base32Alphabet.at(index) ?? "")\n        }\n    }\n    if bitsInBuffer > 0 {\n        var index= (buffer << (5 - bitsInBuffer)) & 31\n        result = result + (base32Alphabet.at(index) ?? "")\n    }\n    // 补齐填充字符，使总长度为 8 的倍数\n    var padding= (8 - (result.len() % 8)) % 8',
     'string result= ""\n    int buffer= 0\n    int bitsInBuffer= 0\n    for i in 0..input.len() {\n        buffer = (buffer << 8) | (input[i] & 0xFF)\n        bitsInBuffer = bitsInBuffer + 8\n        for bitsInBuffer >= 5 {\n            bitsInBuffer = bitsInBuffer - 5\n            int index= (buffer >> bitsInBuffer) & 31\n            buffer = buffer & ((1 << bitsInBuffer) - 1)\n            result = result + (base32Alphabet.at(index) ?? "")\n        }\n    }\n    if bitsInBuffer > 0 {\n        int index= (buffer << (5 - bitsInBuffer)) & 31\n        result = result + (base32Alphabet.at(index) ?? "")\n    }\n    // 补齐填充字符，使总长度为 8 的倍数\n    int padding= (8 - (result.len() % 8)) % 8'),
    ('var result: int[] = [0]\n    result.resize(0)\n    var buffer= 0\n    var bitsInBuffer= 0\n    // 去掉尾部填充字符 "="\n    var paddedLen= input.len()\n    for paddedLen > 0 && (input.at(paddedLen - 1) ?? "") == "=" {\n        paddedLen = paddedLen - 1\n    }\n    for i in 0..paddedLen {\n        var ch= input.at(i) ?? ""\n        var index= base32Alphabet.indexOf(ch)\n        if index < 0 {\n            index = 0\n        }\n        buffer = (buffer << 5) | index\n        bitsInBuffer = bitsInBuffer + 5\n        for bitsInBuffer >= 8 {\n            bitsInBuffer = bitsInBuffer - 8\n            var byteVal= (buffer >> bitsInBuffer) & 0xFF\n            buffer = buffer & ((1 << bitsInBuffer) - 1)\n            result.push(byteVal)\n        }\n    }',
     'int[] result = [0]\n    result.resize(0)\n    int buffer= 0\n    int bitsInBuffer= 0\n    // 去掉尾部填充字符 "="\n    int paddedLen= input.len()\n    for paddedLen > 0 && (input.at(paddedLen - 1) ?? "") == "=" {\n        paddedLen = paddedLen - 1\n    }\n    for i in 0..paddedLen {\n        string ch= input.at(i) ?? ""\n        int index= base32Alphabet.indexOf(ch)\n        if index < 0 {\n            index = 0\n        }\n        buffer = (buffer << 5) | index\n        bitsInBuffer = bitsInBuffer + 5\n        for bitsInBuffer >= 8 {\n            bitsInBuffer = bitsInBuffer - 8\n            int byteVal= (buffer >> bitsInBuffer) & 0xFF\n            buffer = buffer & ((1 << bitsInBuffer) - 1)\n            result.push(byteVal)\n        }\n    }'),
]

# ---------------- unicode/utf8.ax ----------------
REPLACEMENTS["unicode/utf8.ax"] = [
    ('var cp= s.codepointAt(i) ?? 0', 'int cp= s.codepointAt(i) ?? 0'),
    ('var s= string.fromCodepoint(rune)', 'string s= string.fromCodepoint(rune)'),
]

# ---------------- unicode/utf16.ax ----------------
REPLACEMENTS["unicode/utf16.ax"] = [
    ('var result: int[] = [0]\n    result.resize(0)\n    for i in 0..s.len() {\n        var cp= s.codepointAt(i) ?? 0\n        if cp <= 0xFFFF {\n            result.push(cp)\n        } else {\n            // 补充平面字符，拆分为代理对（surrogate pair）\n            var cpPrime= cp - 0x10000\n            var high= 0xD800 + (cpPrime >> 10)\n            var low= 0xDC00 + (cpPrime & 0x3FF)\n            result.push(high)\n            result.push(low)\n        }\n    }',
     'int[] result = [0]\n    result.resize(0)\n    for i in 0..s.len() {\n        int cp= s.codepointAt(i) ?? 0\n        if cp <= 0xFFFF {\n            result.push(cp)\n        } else {\n            // 补充平面字符，拆分为代理对（surrogate pair）\n            int cpPrime= cp - 0x10000\n            int high= 0xD800 + (cpPrime >> 10)\n            int low= 0xDC00 + (cpPrime & 0x3FF)\n            result.push(high)\n            result.push(low)\n        }\n    }'),
    ('var result= ""\n    for var i= 0; i < s.len(); i++ {\n        var cu= s.at(i) ?? 0\n        if cu >= 0xD800 && cu <= 0xDBFF && i + 1 < s.len() {\n            var next= s.at(i + 1) ?? 0\n            if next >= 0xDC00 && next <= 0xDFFF {\n                // 代理对，合并为一个码点\n                var cp= 0x10000 + ((cu - 0xD800) << 10) + (next - 0xDC00)\n                var ch= std.unicode.utf8.encodeRune(cp)\n                result = result + ch\n                i = i + 2\n                continue\n            }\n        }\n        var ch= std.unicode.utf8.encodeRune(cu)\n        result = result + ch\n    }',
     'string result= ""\n    for int i= 0; i < s.len(); i++ {\n        int cu= s.at(i) ?? 0\n        if cu >= 0xD800 && cu <= 0xDBFF && i + 1 < s.len() {\n            int next= s.at(i + 1) ?? 0\n            if next >= 0xDC00 && next <= 0xDFFF {\n                // 代理对，合并为一个码点\n                int cp= 0x10000 + ((cu - 0xD800) << 10) + (next - 0xDC00)\n                string ch= std.unicode.utf8.encodeRune(cp)\n                result = result + ch\n                i = i + 2\n                continue\n            }\n        }\n        string ch= std.unicode.utf8.encodeRune(cu)\n        result = result + ch\n    }'),
    ('var count= 0\n    for i in 0..s.len() {\n        var cp= s.codepointAt(i) ?? 0\n        if cp <= 0xFFFF {\n            count = count + 1\n        } else {\n            count = count + 2\n        }\n    }',
     'int count= 0\n    for i in 0..s.len() {\n        int cp= s.codepointAt(i) ?? 0\n        if cp <= 0xFFFF {\n            count = count + 1\n        } else {\n            count = count + 2\n        }\n    }'),
]

# ---------------- crypto/tls.ax ----------------
REPLACEMENTS["crypto/tls.ax"] = [
    ('var tmp= ""\n    var n= 0', 'string tmp= ""\n    int n= 0'),
]

# ================= 执行替换 =================

def replace_in_file(rel_path, replacements):
    abs_path = os.path.join(STD, rel_path)
    if not os.path.exists(abs_path):
        print(f"SKIP (not found): {rel_path}")
        return 0
    with open(abs_path, "r", encoding="utf-8") as f:
        content = f.read()
    original = content
    count = 0
    for old, new in replacements:
        if old in content:
            content = content.replace(old, new, 1)
            count += 1
        else:
            print(f"  NOT FOUND in {rel_path}: {old[:60]}...")
    if content != original:
        with open(abs_path, "w", encoding="utf-8") as f:
            f.write(content)
        print(f"UPDATED {rel_path}: {count}/{len(replacements)} replacements applied")
    else:
        print(f"UNCHANGED {rel_path}")
    return count

total = 0
for rel_path, repls in REPLACEMENTS.items():
    total += replace_in_file(rel_path, repls)

print(f"\nTotal replacements applied: {total}")
