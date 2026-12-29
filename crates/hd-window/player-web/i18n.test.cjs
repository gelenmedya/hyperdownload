const { test } = require("node:test");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const vm = require("node:vm");
const path = require("node:path");
const js = fs.readFileSync(path.join(__dirname,"app.js"),"utf8");
function node(label="") {
  return { dataset: {label}, tagName: "BUTTON", style: {setProperty(){}},
    children: [], setAttribute(k,v){this[k]=v;}, toggleAttribute(){},
    appendChild(child){this.children.push(child);}, addEventListener(){},
    getAttribute(k){return this[k];} };
}
async function start(lang, host) {
  const header=node("Back to downloads"), status=node(), input=node(), html=node();
  const doc = {documentElement: html, body: node(),
    querySelector(s){return ({"#status":status,"header":header,"#sub-input":input})[s] || node();},
    querySelectorAll(s){return s==="[data-label]" || s==="header button" || s==="button[aria-label]" ? [header] : [];},
    createElement(){return node();}, addEventListener(){}};
  const ctx=vm.createContext({document:doc,location:{search:"?lang="+lang+"&gid=test&file=1&token=fixture"},
    window:{addEventListener(){}}, URLSearchParams, Intl, AbortSignal,
    setTimeout(){}, clearTimeout(){}, console,
    fetch:async(url)=>url==="/player/look" ? {ok:true,status:200,headers:{get:()=>"application/json"},
      json:async()=>host?{theme:"dark",colors:{},language:host}:null} : {ok:false,status:404}});
  vm.runInContext(js,ctx);
  await new Promise(setImmediate);
  return {ctx,header,status,html};
}
test("Korean launch actually localizes player failure, retry, and accessible header",async()=>{
 const {ctx,header,status,html}=await start("ko-KR");
 assert.equal(html.lang,"ko"); assert.equal(header["aria-label"],"다운로드로 돌아가기");
 assert.equal(status.textContent,"더 이상 이 파일을 사용할 수 없습니다.");
 assert.equal(status.children[0].textContent,"다시 시도");
 assert.equal(vm.runInContext('tr("Track {}").replace("{}", 2)',ctx),"트랙 2");
 assert.equal(vm.runInContext('tr("C:\\\\path{X}")',ctx),"C:\\path{X}");
});
test("English fallback stays English",async()=>{
 const {header,status,html}=await start("en");
 assert.equal(html.lang,"en"); assert.equal(header["aria-label"],"Back to downloads");
 assert.equal(status.textContent,"The file is no longer available.");
 assert.equal(status.children[0].textContent,"Retry");
});
test("Host language takes precedence, including accessible labels",async()=>{
 const {header,html}=await start("en","KO_kr");
 assert.equal(html.lang,"ko"); assert.equal(header["aria-label"],"다운로드로 돌아가기");
});
