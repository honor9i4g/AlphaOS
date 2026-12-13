/* ars.c - Alpha Runtime Service for .alphx apps (flat userspace, not ELF/kernel).
 * Usage: ars <app.alphx> [args...]
 * Env: ALPHX_HOST (default 172.27.192.1), ALPHX_PORT (default 1235)
 */
#ifndef _WIN32
#define _POSIX_C_SOURCE 200809L
#endif
#include "alphx.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <stdint.h>
#include <time.h>
#ifndef _WIN32
#include <sys/mman.h>
#include <sys/socket.h>
#include <netdb.h>
#include <unistd.h>
#include <fcntl.h>
#endif

static void api_putc(char c){ putchar(c); fflush(stdout); }
static void api_puts(const char *s){ fputs(s, stdout); fflush(stdout); }
static void api_exit(int c){ exit(c); }
static uint64_t api_ticks(void){
#ifndef _WIN32
    struct timespec ts; clock_gettime(CLOCK_MONOTONIC, &ts);
    return (uint64_t)ts.tv_sec*1000000000ull + ts.tv_nsec;
#else
    return 0;
#endif
}
static int api_kcmd_open(void){
#ifndef _WIN32
    const char *host=getenv("ALPHX_HOST"); if(!host) host="172.27.192.1";
    const char *port=getenv("ALPHX_PORT"); if(!port) port="1235";
    struct addrinfo hints,*res=NULL; memset(&hints,0,sizeof(hints));
    hints.ai_family=AF_INET; hints.ai_socktype=SOCK_STREAM;
    if(getaddrinfo(host,port,&hints,&res)!=0) return -1;
    int s=socket(res->ai_family,res->ai_socktype,res->ai_protocol);
    if(s<0){freeaddrinfo(res);return -1;}
    if(connect(s,res->ai_addr,res->ai_addrlen)<0){close(s);freeaddrinfo(res);return -1;}
    freeaddrinfo(res);
    int fl=fcntl(s,F_GETFL,0); fcntl(s,F_SETFL,fl|O_NONBLOCK);
    return s;
#else
    return -1;
#endif
}
static int api_kcmd_send(int fd,const char *buf,unsigned long len){
#ifndef _WIN32
    unsigned long sent=0; while(sent<len){ ssize_t n=send(fd,buf+sent,len-sent,0); if(n<=0) return -1; sent+=(unsigned long)n; } return 0;
#else
    (void)fd;(void)buf;(void)len;return -1;
#endif
}
static int api_kcmd_recv(int fd,char *buf,unsigned long cap){
#ifndef _WIN32
    if (cap == 0) return 0;
    ssize_t n = recv(fd, buf, cap - 1, MSG_DONTWAIT);
    if (n <= 0) return 0;
    buf[n] = '\0';
    return (int)n;
#else
    (void)fd; (void)buf; (void)cap; return 0;
#endif
}
static void api_kcmd_close(int fd){ (void)fd; }
static void api_msleep(long ms){
#ifndef _WIN32
    struct timespec ts; ts.tv_sec=ms/1000; ts.tv_nsec=(ms%1000)*1000000L; while(nanosleep(&ts,&ts)==-1){}
#endif
}
static int api_read_line(char *buf,unsigned long cap){
    if (cap == 0) return 0;
    unsigned long len = 0;
    int c;
    while ((c = getchar()) != EOF) {
        if (c == '\n') break;
        if (c == '\r') continue;
        if (len + 1 < cap) buf[len++] = (char)c;
    }
    buf[len] = '\0';
    return (c != EOF || len > 0) ? 1 : 0;
}
static const ars_api_t API = {
    ALPHX_VERSION, api_putc, api_puts, api_exit, api_ticks,
    api_kcmd_open, api_kcmd_send, api_kcmd_recv, api_kcmd_close,
    api_msleep, api_read_line
};
static void *alloc_exec(size_t n){
#ifndef _WIN32
    void *p=mmap(NULL,n,PROT_READ|PROT_WRITE|PROT_EXEC,MAP_PRIVATE|MAP_ANONYMOUS,-1,0);
    return (p==MAP_FAILED)?NULL:p;
#else
    (void)n; return NULL;
#endif
}
int main(int argc,char **argv){
    if(argc<2){ fprintf(stderr,"ars: Alpha Runtime Service (.alphx apps only)\nusage: ars <app.alphx> [args...]\n"); return 1; }
    FILE *f=fopen(argv[1],"rb"); if(!f){perror("ars: open");return 1;}
    fseek(f,0,SEEK_END); long fs=ftell(f); fseek(f,0,SEEK_SET);
    uint8_t *file=malloc(fs); if(fread(file,1,fs,f)!=(size_t)fs){fclose(f);free(file);return 1;} fclose(f);
    alphx_header_t *h=(alphx_header_t*)file;
    if(memcmp(h->magic,ALPHX_MAGIC,8)!=0){fprintf(stderr,"ars: bad .alphx magic\n");return 1;}
    if(h->version!=ALPHX_VERSION){fprintf(stderr,"ars: bad .alphx version\n");return 1;}
    size_t total=(size_t)h->size+(size_t)h->bss_size;
    void *base=alloc_exec(total); if(!base){fprintf(stderr,"ars: out of memory\n");return 1;}
    memcpy(base,file+sizeof(alphx_header_t),h->size);
    if(h->bss_size) memset((uint8_t*)base+h->size,0,h->bss_size);
    char **av=(argc>2)?&argv[2]:&argv[1]; int ac=argc>2?argc-2:0;
    alphx_entry_t entry=(alphx_entry_t)((uint8_t*)base+(h->entry-h->base));
    entry(&API,av,ac);
    return 0;
}
