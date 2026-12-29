// What the iPhone app calls: src/ios.rs, as src/android.rs is for Android.
//
// Where things go is said by the same GODL_* variables as on Android, set
// with setenv() before godl_start(). Every char * returned is UTF-8, never
// NULL, and has to be given back to godl_free(). All of these may block, and
// so aren't for the main thread, except where it says so.
#ifndef GODL_H
#define GODL_H

#include <stdbool.h>
#include <stdint.h>

// Starts the daemon unless it's running, and says where its page is:
// {"address": "http://127.0.0.1:1234/?token=…", "username": "", "password": ""}
// or {"error": "why it didn't start"}. Username and password are only set if
// the page asks for them.
char *godl_start(void);

// After the app has been asleep iOS may have closed what godl listens on.
// Listens again where that's so, and answers as godl_start() does.
char *godl_wake(void);

// A messages::Status as JSON, or "" if godl isn't running.
char *godl_status(void);

// A list of messages::Ended as JSON: those since the last call.
char *godl_ended(void);

// Resumes or pauses every download.
void godl_all(bool go);

// Tries again a job that failed.
void godl_again(const char *job);

// Whether the network costs. Any thread, also before godl_start().
void godl_network(bool metered);

// Starts what's due by now.
void godl_look(void);

// Ends the sharing of a folder.
void godl_unshare(void);

void godl_free(char *s);

#endif
