#import <AVFoundation/AVFoundation.h>
#import <Foundation/Foundation.h>
#include <stdint.h>

int32_t vss_mic_auth_status(void) {
    AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
    switch (status) {
        case AVAuthorizationStatusNotDetermined:
            return 0; // prompt
        case AVAuthorizationStatusRestricted:
            return 1; // restricted
        case AVAuthorizationStatusDenied:
            return 2; // denied
        case AVAuthorizationStatusAuthorized:
            return 3; // granted
        default:
            return 0;
    }
}

int32_t vss_mic_request_access(void) {
    AVAuthorizationStatus status = [AVCaptureDevice authorizationStatusForMediaType:AVMediaTypeAudio];
    if (status == AVAuthorizationStatusAuthorized) {
        return 3;
    }
    if (status == AVAuthorizationStatusDenied) {
        return 2;
    }
    if (status == AVAuthorizationStatusRestricted) {
        return 1;
    }
    __block BOOL grantedResult = NO;
    dispatch_semaphore_t sem = dispatch_semaphore_create(0);
    [AVCaptureDevice requestAccessForMediaType:AVMediaTypeAudio completionHandler:^(BOOL granted) {
        grantedResult = granted;
        dispatch_semaphore_signal(sem);
    }];
    dispatch_semaphore_wait(sem, DISPATCH_TIME_FOREVER);
    return grantedResult ? 3 : 2;
}
