// CPU-only, pipe-only resident worker for official llama.cpp v0.9.0.
#include "llama.h"
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <mutex>
#include <string>
#include <thread>
#include <vector>
#include <csignal>
using Clock=std::chrono::steady_clock;
static uint64_t get(const std::string &s,size_t p,int n){uint64_t v=0;for(int i=0;i<n;i++)v|=uint64_t((unsigned char)s[p+i])<<(8*i);return v;}
static void put(std::string &s,uint64_t v,int n){for(int i=0;i<n;i++)s.push_back(char(v>>(8*i)));}
static std::mutex output;
static bool respond(uint64_t id,uint32_t status,uint64_t us,const std::string &text){
 std::lock_guard<std::mutex> lock(output);std::string b;put(b,1,1);put(b,128,1);put(b,0,2);put(b,id,8);put(b,status,4);put(b,us,8);b+=text;std::string prefix;put(prefix,b.size(),4);
 return fwrite(prefix.data(),1,4,stdout)==4 && fwrite(b.data(),1,b.size(),stdout)==b.size() && fflush(stdout)==0;
}
static bool exact(char *p,size_t n){return fread(p,1,n,stdin)==n;}
// Reject malformed UTF-8, including surrogate and overlong encodings.
static bool utf8(const std::string &s){size_t i=0;while(i<s.size()){uint32_t c=(unsigned char)s[i++];if(c<128)continue;int n;uint32_t min;if(c>=194&&c<=223){n=1;c&=31;min=128;}else if(c>=224&&c<=239){n=2;c&=15;min=2048;}else if(c>=240&&c<=244){n=3;c&=7;min=65536;}else return false;while(n--){if(i==s.size())return false;unsigned char x=s[i++];if((x&192)!=128)return false;c=(c<<6)|(x&63);}if(c<min||c>0x10ffff||(c>=0xd800&&c<=0xdfff))return false;}return true;}
struct Request{uint64_t id=0;uint32_t tokens=0;std::string prompt;Clock::time_point deadline;};
struct State{std::mutex m;std::condition_variable cv;bool occupied=false,stop=false;Request req;std::atomic<bool> cancel{false},exit{false};Clock::time_point deadline;};
static bool aborted(void *p){auto &s=*(State*)p;return s.cancel.load()||s.exit.load()||Clock::now()>=s.deadline;}
static void silent_log(enum ggml_log_level,const char*,void*){} // Never echo prompt/token data.
static void run(llama_context *ctx,const llama_vocab *vocab,State &s){
 for(;;){Request r;{std::unique_lock<std::mutex> l(s.m);s.cv.wait(l,[&]{return s.occupied||s.stop;});if(s.stop&&!s.occupied)break;r=s.req;s.deadline=r.deadline;}
 auto start=Clock::now();uint32_t status=0;std::string result;
 try{
 llama_memory_clear(llama_get_memory(ctx),true);
 int n=-llama_tokenize(vocab,r.prompt.data(),r.prompt.size(),nullptr,0,true,true);
 if(n<=0||n+int(r.tokens)>2048){status=1;result="prompt exceeds context capacity";}
 else {
 std::vector<llama_token> ts(n);if(llama_tokenize(vocab,r.prompt.data(),r.prompt.size(),ts.data(),n,true,true)!=n){status=5;result="tokenization failed";}
 else {
 auto *sampler=llama_sampler_init_greedy();auto *batch=llama_batch_ext_init(ctx);int pos=0;
 for(uint32_t step=0;step<r.tokens;step++){
 if(aborted(&s))break;
 llama_batch_ext_clear(batch);
 for(size_t i=0;i<ts.size();i++){int idx=llama_batch_ext_add_token(batch,0,ts[i]);llama_pos p=pos++;llama_batch_ext_set_pos(batch,idx,&p);}
 llama_batch_ext_set_output_logits(batch,ts.size()-1,true);
 int rc=llama_process(ctx,LLAMA_PROCESS_TYPE_DECODE,batch);
 if(rc){if(!aborted(&s)){status=5;result="decode failed";}break;}
 if(aborted(&s))break;
 auto token=llama_sampler_sample(sampler,ctx,-1);if(llama_vocab_is_eog(vocab,token))break;
 char buf[4096];int len=llama_token_to_piece(vocab,token,buf,sizeof(buf),0,false);
 if(len<0||result.size()+size_t(len)>32768){status=5;result="output exceeds bound";break;}
 result.append(buf,len);ts.assign(1,token);
 }
 llama_batch_ext_free(batch);llama_sampler_free(sampler);
 }
 }
 if(s.cancel.load()||s.exit.load()){status=3;result="cancelled";}else if(Clock::now()>=r.deadline){status=4;result="deadline exceeded";}
 if(status==0&&!utf8(result)){status=5;result="incomplete UTF-8 output";}
 }catch(...){status=5;result="inference exception";}
 uint64_t us=std::chrono::duration_cast<std::chrono::microseconds>(Clock::now()-start).count();
 // Keep occupied until response is flushed, so a new request cannot cancel the old one.
 {std::lock_guard<std::mutex> l(s.m);if(!respond(r.id,status,us,result)){s.stop=true;s.exit=true;}s.req=Request{};s.occupied=false;if(s.stop)break;}
 }
}
int main(int argc,char **argv){
 std::signal(SIGPIPE,SIG_IGN);
 if(argc<2||argc>3||(argc==3&&std::strcmp(argv[2],"--experimental-gpt2-override"))){respond(0,1,0,"usage: resident-zenz MODEL [--experimental-gpt2-override]");return 2;}
 llama_log_set(silent_log,nullptr);llama_backend_init();auto mp=llama_model_default_params();mp.n_gpu_layers=0;
 llama_model_kv_override overrides[2]{};
 if(argc==3){overrides[0].tag=LLAMA_KV_OVERRIDE_TYPE_STR;std::strcpy(overrides[0].key,"tokenizer.ggml.pre");std::strcpy(overrides[0].val_str,"gpt-2");mp.kv_overrides=overrides;}
 auto *model=llama_model_load_from_file(argv[1],mp);if(!model){respond(0,5,0,"model load failed; unsupported tokenizer requires explicit experimental option");llama_backend_free();return 1;}
 State s;auto cp=llama_context_default_params();cp.n_ctx=2048;cp.n_batch=2048;cp.n_ubatch=128;cp.n_threads=4;cp.n_threads_batch=4;cp.abort_callback=aborted;cp.abort_callback_data=&s;
 auto *ctx=llama_init_from_model(model,cp);if(!ctx){respond(0,5,0,"context initialization failed");llama_model_free(model);llama_backend_free();return 1;}
 respond(0,0,0,"ready");std::thread inference(run,ctx,llama_model_get_vocab(model),std::ref(s));
 while(true){std::string prefix(4,'\0');if(!exact(prefix.data(),4))break;uint32_t len=get(prefix,0,4);if(len<12||len>65536){respond(0,1,0,"invalid frame length");break;}std::string b(len,'\0');if(!exact(b.data(),len))break;
 uint64_t id=get(b,4,8);uint8_t kind=b[1];if(b[0]!=1||get(b,2,2)!=0){respond(id,1,0,"invalid protocol header");continue;}
 if(kind==3&&len==12)break;
 if(kind==2&&len==12){std::lock_guard<std::mutex> l(s.m);if(s.occupied&&s.req.id==id)s.cancel=true;continue;}
 if(kind!=1||len<21||len>16404||id==0){respond(id,1,0,"invalid request");continue;}
 uint32_t deadline=get(b,12,4),tokens=get(b,16,4);std::string prompt=b.substr(20);
 if(deadline<1||deadline>60000||tokens<1||tokens>128||!utf8(prompt)){respond(id,1,0,"invalid inference parameters");continue;}
 {std::lock_guard<std::mutex> l(s.m);if(s.occupied){respond(id,2,0,"busy");continue;}s.req={id,tokens,std::move(prompt),Clock::now()+std::chrono::milliseconds(deadline)};s.cancel=false;s.occupied=true;}s.cv.notify_one();
 }
 {std::lock_guard<std::mutex> l(s.m);s.stop=true;s.exit=true;}s.cv.notify_one();inference.join();llama_free(ctx);llama_model_free(model);llama_backend_free();return 0;
}
